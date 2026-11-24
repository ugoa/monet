use std::{
    io,
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use futures::channel::mpsc as futures_mpsc;
use polling::{Event, Events, Poller};
use socket2::{Domain, Protocol, Socket, Type};
use tracing::{error, trace};

use crate::shutdown::{Control, ShutdownHandle, SignalGuard, watch_signals};

const BACKLOG: i32 = 1024;
const LISTENER: usize = 0;

pub(super) fn bind_any(addrs: &[SocketAddr]) -> TcpListener {
    let mut last_err = None;
    for &addr in addrs {
        match bind(addr) {
            Ok(listener) => return listener,
            Err(e) => last_err = Some(e),
        }
    }
    match last_err {
        Some(e) => panic!("cannot listen on {addrs:?}: {e}"),
        None => panic!("the address passed to `bind` resolved to no addresses"),
    }
}

fn bind(addr: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    socket.listen(BACKLOG)?;
    Ok(socket.into())
}

pub(super) type Inbox = futures_mpsc::UnboundedReceiver<TcpStream>;

pub(super) struct Acceptor {
    workers: Vec<futures_mpsc::UnboundedSender<TcpStream>>,
    next: usize,
}

pub(super) fn channels(n: usize) -> (Acceptor, Vec<Inbox>) {
    let (workers, inboxes) = (0..n).map(|_| futures_mpsc::unbounded()).unzip();
    (Acceptor { workers, next: 0 }, inboxes)
}

impl Acceptor {
    pub(super) fn run(
        mut self,
        listener: TcpListener,
        ready: mpsc::Receiver<()>,
        control: &Arc<Control>,
        signals: bool,
    ) -> Option<SignalGuard> {
        let n = self.workers.len();
        let started = ready.iter().take(n).count();
        if started < n {
            error!(
                "{} of {n} workers failed to start; shutting down",
                n - started
            );
            ShutdownHandle(Arc::clone(control)).force();
            return None;
        }

        control.ready.fire();

        let guard = signals.then(|| watch_signals(control));
        if let Err(e) = self.accept(&listener, control) {
            error!("cannot accept connections: {e}");
        }
        guard
    }

    fn accept(&mut self, listener: &TcpListener, control: &Control) -> io::Result<()> {
        listener.set_nonblocking(true)?;
        if control.poller.get().is_none() {
            let _ = control.poller.set(Poller::new()?);
        }
        let poller = control.poller.get().expect(crate::NEVER_FAIL);
        // SAFETY: the listener is removed from the poller below, before it is dropped.
        unsafe { poller.add(listener, Event::readable(LISTENER))? };
        trace!("Accepting connections on {:?}", listener.local_addr());

        let mut events = Events::new();
        let result = loop {
            if control.draining.has_fired() {
                break Ok(());
            }
            events.clear();
            match poller.wait(&mut events, None) {
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => break Err(e),
            }
            if events.iter().all(|event| event.key != LISTENER) {
                continue;
            }
            if !self.accept_ready(listener) {
                break Ok(());
            }
            if let Err(e) = poller.modify(listener, Event::readable(LISTENER)) {
                break Err(e);
            }
        };
        poller.delete(listener)?;
        result
    }

    fn accept_ready(&mut self, listener: &TcpListener) -> bool {
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // Without TCP_NODELAY, a body written after the head waits for the client's
                    // delayed ACK, which takes up to 40 ms on Linux. If setting it fails, the
                    // connection is most likely already gone, and serving it fails on its own.
                    // Ref: https://github.com/tower-rs/tower-http/issues/352
                    let _ = stream.set_nodelay(true);
                    if !self.dispatch(stream) {
                        return false;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
                Err(e) if is_transient(&e) => (),
                Err(e) => {
                    error!("accept error: {e}");
                    thread::sleep(Duration::from_millis(500));
                    return true;
                }
            }
        }
    }

    fn dispatch(&mut self, mut stream: TcpStream) -> bool {
        while !self.workers.is_empty() {
            let i = self.next % self.workers.len();
            match self.workers[i].unbounded_send(stream) {
                Ok(()) => {
                    self.next = i + 1;
                    return true;
                }
                Err(e) => {
                    stream = e.into_inner();
                    self.workers.remove(i);
                    self.next = i;
                }
            }
        }
        false
    }
}

fn is_transient(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_connections_have_tcp_nodelay_set() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();

        let (mut acceptor, mut inboxes) = channels(1);
        assert!(acceptor.accept_ready(&listener));

        let stream = inboxes[0].try_recv().unwrap();
        assert!(stream.nodelay().unwrap());
    }
}
