//! One thread accepts the connections and hands them to the workers, round-robin.

use std::{
    io,
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, Thread},
    time::Duration,
};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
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

/// Counts a worker's open connections. Only the acceptor adds to it.
#[derive(Clone)]
struct Slots {
    open: Arc<AtomicUsize>,
    max: usize,
    acceptor: Thread,
}

impl Slots {
    fn take(&self) -> bool {
        if self.open.load(Ordering::Acquire) >= self.max {
            return false;
        }
        self.open.fetch_add(1, Ordering::AcqRel);
        true
    }
}

/// A connection's slot. Dropping it frees the slot, and wakes the acceptor if the worker was full.
pub(super) struct Slot(Slots);

impl Drop for Slot {
    fn drop(&mut self) {
        if self.0.open.fetch_sub(1, Ordering::AcqRel) == self.0.max {
            self.0.acceptor.unpark();
        }
    }
}

/// A worker's end of the hand-off.
pub(super) struct Inbox {
    pub(super) conns: UnboundedReceiver<TcpStream>,
    slots: Slots,
}

impl Inbox {
    /// The slot of a connection that this worker just received.
    pub(super) fn slot(&self) -> Slot {
        Slot(self.slots.clone())
    }
}

struct Outbox {
    conns: UnboundedSender<TcpStream>,
    slots: Slots,
}

pub(super) struct Acceptor {
    workers: Vec<Outbox>,
    next: usize,
}

/// An acceptor for `n` workers, to run on the current thread, and an inbox for each worker.
pub(super) fn channels(n: usize, max_connections: usize) -> (Acceptor, Vec<Inbox>) {
    let acceptor = thread::current();
    let (outboxes, inboxes) = (0..n)
        .map(|_| {
            let (tx, rx) = unbounded();
            let slots = Slots {
                open: Arc::new(AtomicUsize::new(0)),
                max: max_connections,
                acceptor: acceptor.clone(),
            };
            let outbox = Outbox {
                conns: tx,
                slots: slots.clone(),
            };
            (outbox, Inbox { conns: rx, slots })
        })
        .unzip();
    (
        Acceptor {
            workers: outboxes,
            next: 0,
        },
        inboxes,
    )
}

impl Acceptor {
    /// Accepts connections once every worker is ready. Returns when a worker fails to start, or
    /// when no worker is left. Dropping the acceptor closes the inboxes, so the workers stop.
    pub(super) fn run(mut self, listener: TcpListener, ready: mpsc::Receiver<()>) {
        // A worker sends once its startup checks pass, and drops its sender either way.
        let n = self.workers.len();
        if ready.iter().take(n).count() < n {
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

    /// Sends `stream` to the next worker with a free slot. Waits while every worker is full.
    /// Returns `false` once no worker is left.
    fn dispatch(&mut self, mut stream: TcpStream) -> bool {
        loop {
            let mut tried = 0;
            while tried < self.workers.len() {
                let i = self.next % self.workers.len();
                self.next = i + 1;
                tried += 1;

                if !self.workers[i].slots.take() {
                    continue;
                }
                match self.workers[i].conns.unbounded_send(stream) {
                    Ok(()) => return true,
                    Err(e) => {
                        // The worker has stopped.
                        stream = e.into_inner();
                        self.workers.remove(i);
                        self.next = i;
                        tried = 0;
                    }
                }
            }
            if self.workers.is_empty() {
                return false;
            }
            thread::park();
        }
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
