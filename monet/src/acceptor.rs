//! One thread accepts the connections and hands them to the workers in round-robin fashion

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

use crate::shutdown::{Control, ServerHandle, SignalGuard, watch_signals};

const BACKLOG: i32 = 1024;
const LISTENER: usize = 0;

/// Binds the first address that works.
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

/// A worker's end of the hand-off. It ends when the acceptor stops.
pub(super) type Inbox = futures_mpsc::UnboundedReceiver<TcpStream>;

pub(super) struct Acceptor {
    workers: Vec<futures_mpsc::UnboundedSender<TcpStream>>,
    next: usize,
}

/// An acceptor for `n` workers, and an inbox for each worker.
pub(super) fn channels(n: usize) -> (Acceptor, Vec<Inbox>) {
    let (workers, inboxes) = (0..n).map(|_| futures_mpsc::unbounded()).unzip();
    (Acceptor { workers, next: 0 }, inboxes)
}

impl Acceptor {
    /// Accepts connections once every worker is ready, until the server stops. Returns early when
    /// a worker fails to start, or when no worker is left. Dropping the acceptor closes the
    /// inboxes, which tells the workers to drain.
    ///
    /// With `signals`, the returned guard makes SIGINT and SIGTERM stop the server. Keep it until
    /// the workers have stopped, so that a second signal can still force them.
    pub(super) fn run(
        mut self,
        listener: TcpListener,
        ready: mpsc::Receiver<()>,
        control: &Arc<Control>,
        signals: bool,
    ) -> Option<SignalGuard> {
        // Each worker sends once when its startup checks pass, then drops its sender. A worker that
        // fails to start drops its sender without sending. Either way, the iterator ends after `n`
        // messages or when every sender is gone, whichever comes first. Fewer than `n` messages
        // means that a worker failed, so the server shuts down instead of serving.
        let n = self.workers.len();
        let started = ready.iter().take(n).count();
        if started < n {
            error!(
                "{} of {n} workers failed to start; shutting down",
                n - started
            );
            // The workers that did start have nothing to finish, so they needn't drain.
            ServerHandle(Arc::clone(control)).stop_now();
            return None;
        }

        // Installed only now: a signal during startup ends the process, as it would without monet.
        let guard = signals.then(|| watch_signals(control));
        if let Err(e) = self.accept(&listener, control) {
            error!("cannot accept connections: {e}");
        }
        guard
    }

    /// Accepts until the server stops. Waits for the listener to be readable, or for a stop request
    /// to wake the poller.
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
            // Checked before each wait, so a stop requested before the poller existed isn't missed.
            if control.draining.has_fired() {
                break Ok(());
            }
            events.clear();
            match poller.wait(&mut events, None) {
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => break Err(e),
            }
            // A wait that a stop request woke up has no event for the listener.
            if events.iter().all(|event| event.key != LISTENER) {
                continue;
            }
            if !self.accept_ready(listener) {
                break Ok(());
            }
            // The poller reports an event once, so ask for the next one.
            if let Err(e) = poller.modify(listener, Event::readable(LISTENER)) {
                break Err(e);
            }
        };
        poller.delete(listener)?;
        result
    }

    /// Accepts every connection that is waiting. Returns `false` once no worker is left.
    fn accept_ready(&mut self, listener: &TcpListener) -> bool {
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if !self.dispatch(stream) {
                        return false;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
                Err(e) if is_transient(&e) => (),
                Err(e) => {
                    // Such as running out of file descriptors: wait for some to be freed.
                    error!("accept error: {e}");
                    thread::sleep(Duration::from_millis(500));
                    return true;
                }
            }
        }
    }

    /// Sends `stream` to the next worker. Returns `false` once no worker is left.
    fn dispatch(&mut self, mut stream: TcpStream) -> bool {
        while !self.workers.is_empty() {
            let i = self.next % self.workers.len();
            match self.workers[i].unbounded_send(stream) {
                Ok(()) => {
                    self.next = i + 1;
                    return true;
                }
                Err(e) => {
                    // The worker has stopped. The next one takes its place at `i`.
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
