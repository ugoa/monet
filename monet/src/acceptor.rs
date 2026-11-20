//! One thread accepts the connections and hands them to the workers in round-robin fashion

use std::{
    io,
    net::{SocketAddr, TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};

use futures::channel::mpsc as futures_mpsc;
use socket2::{Domain, Protocol, Socket, Type};
use tracing::{error, trace};

const BACKLOG: i32 = 1024;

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
    /// Accepts connections once every worker is ready. Returns when a worker fails to start, or
    /// when no worker is left. Dropping the acceptor closes the inboxes, so the workers stop.
    pub(super) fn run(mut self, listener: TcpListener, ready: mpsc::Receiver<()>) {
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
            return;
        }
        trace!("Accepting connections on {:?}", listener.local_addr());

        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if !self.dispatch(stream) {
                        return;
                    }
                }
                Err(e) if is_transient(&e) => (),
                Err(e) => {
                    // Such as running out of file descriptors: wait for some to be freed.
                    error!("accept error: {e}");
                    thread::sleep(Duration::from_millis(500));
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
            | io::ErrorKind::WouldBlock
    )
}
