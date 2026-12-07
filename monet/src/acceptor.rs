use std::{
    fmt, io,
    net::{SocketAddr, TcpStream},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};
#[cfg(unix)]
use std::{
    fs,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
};

use futures::channel::mpsc as futures_mpsc;
use mio::{
    Events, Interest, Poll, Token, Waker,
    event::Source,
    net::TcpListener,
};
#[cfg(unix)]
use mio::net::UnixListener;
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use tracing::{error, trace};

use crate::shutdown::{Control, ShutdownHandle, SignalGuard, watch_signals};

const BACKLOG: i32 = 1024;
const WAKE: Token = Token(usize::MAX);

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
    socket.set_nonblocking(true)?;
    Ok(TcpListener::from_std(socket.into()))
}

/// Listens on the Unix socket at `path`.
#[cfg(unix)]
pub(super) fn bind_unix(path: &Path) -> UnixListener {
    bind_unix_socket(path).unwrap_or_else(|e| panic!("cannot listen on {}: {e}", path.display()))
}

/// A socket file that a server left behind when it stopped is replaced, but a running server's
/// socket isn't, and neither is a file that isn't a socket.
#[cfg(unix)]
fn bind_unix_socket(path: &Path) -> io::Result<UnixListener> {
    if is_stale_socket(path) {
        fs::remove_file(path)?;
    }
    let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
    socket.bind(&socket2::SockAddr::unix(path)?)?;
    socket.listen(BACKLOG)?;
    socket.set_nonblocking(true)?;
    Ok(UnixListener::from_std(socket.into()))
}

/// Whether `path` is a socket file that nothing listens on.
#[cfg(unix)]
fn is_stale_socket(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;

    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
        && UnixStream::connect(path).is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
}

pub(super) enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(UnixListener, PathBuf),
    #[cfg(feature = "tls")]
    Tls(TcpListener, Arc<rustls::ServerConfig>),
}

impl Listener {
    pub(super) fn socket_file(&self) -> Option<PathBuf> {
        match self {
            #[cfg(unix)]
            Self::Unix(_, path) => Some(path.clone()),
            _ => None,
        }
    }

    fn source(&mut self) -> &mut dyn Source {
        match self {
            Self::Tcp(listener) => listener,
            #[cfg(unix)]
            Self::Unix(listener, _) => listener,
            #[cfg(feature = "tls")]
            Self::Tls(listener, _) => listener,
        }
    }

    fn accept(&self) -> io::Result<Stream> {
        #[cfg(test)]
        if tests::FAIL_NEXT_ACCEPT.take() {
            return Err(io::Error::other("injected accept error"));
        }
        match self {
            Self::Tcp(listener) => accept_tcp(listener).map(Stream::Tcp),
            #[cfg(unix)]
            Self::Unix(listener, _) => {
                let (socket, _) = SockRef::from(listener).accept()?;
                Ok(Stream::Unix(socket.into()))
            }
            #[cfg(feature = "tls")]
            Self::Tls(listener, config) => {
                accept_tcp(listener).map(|stream| Stream::Tls(stream, Arc::clone(config)))
            }
        }
    }
}

// socket2's accept keeps the blocking mode that std's accept gave. mio's makes the stream non-blocking.
fn accept_tcp(listener: &TcpListener) -> io::Result<TcpStream> {
    let stream = TcpStream::from(SockRef::from(listener).accept()?.0);
    // Without TCP_NODELAY, a body written after the head waits for the client's delayed ACK,
    // Ref: https://github.com/tower-rs/tower-http/issues/352
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

impl fmt::Debug for Listener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp(listener) => write!(f, "{:?}", listener.local_addr()),
            #[cfg(unix)]
            Self::Unix(_, path) => write!(f, "{}", path.display()),
            #[cfg(feature = "tls")]
            Self::Tls(listener, _) => write!(f, "{:?} with TLS", listener.local_addr()),
        }
    }
}

pub(crate) enum Stream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
    #[cfg(feature = "tls")]
    Tls(TcpStream, Arc<rustls::ServerConfig>),
}

impl Stream {
    pub(crate) fn is_tls(&self) -> bool {
        #[cfg(feature = "tls")]
        if let Self::Tls(..) = self {
            return true;
        }
        false
    }

    pub(crate) fn peer_addr(&self) -> Option<SocketAddr> {
        match self {
            Self::Tcp(stream) => stream.peer_addr().ok(),
            #[cfg(unix)]
            Self::Unix(_) => None,
            #[cfg(feature = "tls")]
            Self::Tls(stream, _) => stream.peer_addr().ok(),
        }
    }
}

pub(super) type Inbox = futures_mpsc::UnboundedReceiver<Stream>;

pub(super) struct Acceptor {
    workers: Vec<futures_mpsc::UnboundedSender<Stream>>,
    next: usize,
}

pub(super) fn channels(n: usize) -> (Acceptor, Vec<Inbox>) {
    let (workers, inboxes) = (0..n).map(|_| futures_mpsc::unbounded()).unzip();
    (Acceptor { workers, next: 0 }, inboxes)
}

impl Acceptor {
    pub(super) fn run(
        mut self,
        mut listeners: Vec<Listener>,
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
        if let Err(e) = self.accept(&mut listeners, control) {
            error!("cannot accept connections: {e}");
        }
        guard
    }

    /// Accepts connections on every listener until the server drains. Each listener is registered
    /// with the poll under its index.
    fn accept(&mut self, listeners: &mut [Listener], control: &Control) -> io::Result<()> {
        let mut poll = Poll::new()?;
        let _ = control.waker.set(Waker::new(poll.registry(), WAKE)?);
        for (key, listener) in listeners.iter_mut().enumerate() {
            poll.registry()
                .register(listener.source(), Token(key), Interest::READABLE)?;
            trace!("Accepting connections on {listener:?}");
        }

        let mut events = Events::with_capacity(listeners.len() + 1);
        let mut ready = Vec::new();
        let mut failed = Vec::new();
        loop {
            if control.draining.has_fired() {
                return Ok(());
            }
            // Readiness is edge-triggered, so a listener that failed gets no new event for the
            // connections still in its queue. Retry it at once.
            let timeout = (!failed.is_empty()).then_some(Duration::ZERO);
            match poll.poll(&mut events, timeout) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
            ready.extend(events.iter().map(|event| event.token().0));
            ready.append(&mut failed);
            for key in ready.drain(..) {
                let Some(listener) = listeners.get(key) else {
                    continue;
                };
                match self.accept_ready(listener) {
                    Accepted::Empty => (),
                    Accepted::Failed => failed.push(key),
                    Accepted::NoWorkers => return Ok(()),
                }
            }
        }
    }

    /// Accepts until the listener's queue is empty.
    fn accept_ready(&mut self, listener: &Listener) -> Accepted {
        loop {
            match listener.accept() {
                Ok(stream) => {
                    if !self.dispatch(stream) {
                        return Accepted::NoWorkers;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Accepted::Empty,
                Err(e) if is_transient(&e) => (),
                Err(e) => {
                    error!("accept error: {e}");
                    thread::sleep(Duration::from_millis(500));
                    return Accepted::Failed;
                }
            }
        }
    }

    // Dispatch new conection to workers in round-robin fashion
    fn dispatch(&mut self, mut stream: Stream) -> bool {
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

enum Accepted {
    Empty,
    Failed,
    NoWorkers,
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
    use std::cell::Cell;

    use super::*;

    thread_local! {
        pub(super) static FAIL_NEXT_ACCEPT: Cell<bool> = const { Cell::new(false) };
    }

    #[test]
    fn a_listener_whose_accept_failed_is_retried_without_a_new_event() {
        let listener = bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut listeners = vec![Listener::Tcp(listener)];
        let control = Control::new();
        let (mut acceptor, mut inboxes) = channels(1);
        let mut inbox = inboxes.remove(0);

        // Stops the loop once the connection arrives, or after 5 seconds if it never does.
        let stopper = thread::spawn({
            let control = Arc::clone(&control);
            move || {
                let accepted = (0..500).any(|_| {
                    thread::sleep(Duration::from_millis(10));
                    inbox.try_recv().is_ok()
                });
                ShutdownHandle(control).start();
                accepted
            }
        });

        // The failed accept uses up the only readiness event, so only the retry can accept.
        FAIL_NEXT_ACCEPT.set(true);
        acceptor.accept(&mut listeners, &control).unwrap();
        assert!(stopper.join().unwrap());
    }

    #[test]
    fn accepted_connections_have_tcp_nodelay_set() {
        let listener = bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let listener = Listener::Tcp(listener);

        let (mut acceptor, mut inboxes) = channels(1);
        // `connect` can return before the connection reaches the accept queue.
        let start = std::time::Instant::now();
        let stream = loop {
            assert!(matches!(acceptor.accept_ready(&listener), Accepted::Empty));
            if let Ok(stream) = inboxes[0].try_recv() {
                break stream;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "no connection accepted");
            thread::sleep(Duration::from_millis(1));
        };

        #[allow(irrefutable_let_patterns)]
        let Stream::Tcp(stream) = stream else {
            panic!("not a TCP connection");
        };
        assert!(stream.nodelay().unwrap());
    }

    #[cfg(unix)]
    mod unix {
        use std::{fs, path::PathBuf};

        use super::super::*;

        /// A path for a socket in the temporary directory, free of any old file.
        fn socket_path(name: &str) -> PathBuf {
            let path =
                std::env::temp_dir().join(format!("monet-{}-{name}.sock", std::process::id()));
            let _ = fs::remove_file(&path);
            path
        }

        #[test]
        fn a_unix_socket_accepts_connections() {
            let path = socket_path("accepts");
            let listener = Listener::Unix(bind_unix(&path), path.clone());
            let _client = UnixStream::connect(&path).unwrap();

            let (mut acceptor, mut inboxes) = channels(1);
            assert!(matches!(acceptor.accept_ready(&listener), Accepted::Empty));
            let stream = inboxes[0].try_recv().unwrap();
            assert!(matches!(stream, Stream::Unix(_)));
            assert_eq!(stream.peer_addr(), None);
            fs::remove_file(path).unwrap();
        }

        #[test]
        fn a_socket_file_that_nothing_listens_on_is_replaced() {
            let path = socket_path("stale");
            drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
            assert!(path.exists());

            let _listener = bind_unix_socket(&path).unwrap();
            assert!(UnixStream::connect(&path).is_ok());
            fs::remove_file(path).unwrap();
        }

        #[test]
        fn the_socket_of_a_running_server_is_kept() {
            let path = socket_path("live");
            let _running = std::os::unix::net::UnixListener::bind(&path).unwrap();

            let err = bind_unix_socket(&path).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
            assert!(UnixStream::connect(&path).is_ok());
            fs::remove_file(path).unwrap();
        }

        #[test]
        fn a_file_that_is_not_a_socket_is_kept() {
            let path = socket_path("file");
            fs::write(&path, "keep me").unwrap();

            assert!(bind_unix_socket(&path).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "keep me");
            fs::remove_file(path).unwrap();
        }
    }
}
