use std::{
    fmt, io,
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};
#[cfg(unix)]
use std::{
    fs,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
};

use futures::channel::mpsc as futures_mpsc;
use polling::{Event, Events, Poller};
use socket2::{Domain, Protocol, Socket, Type};
use tracing::{error, trace};

use crate::shutdown::{Control, ShutdownHandle, SignalGuard, watch_signals};

const BACKLOG: i32 = 1024;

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
    Ok(socket.into())
}

/// Whether `path` is a socket file that nothing listens on.
#[cfg(unix)]
fn is_stale_socket(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;

    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
        && UnixStream::connect(path).is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
}

/// What the server listens on.
pub enum Listener {
    Tcp(TcpListener),
    /// A Unix socket, and the path of its file.
    #[cfg(unix)]
    Unix(UnixListener, PathBuf),
    /// A TCP listener whose connections start with a TLS handshake.
    #[cfg(feature = "tls")]
    Tls(TcpListener, Arc<rustls::ServerConfig>),
}

impl Listener {
    /// The file of a Unix socket, which the server removes when it stops.
    pub(super) fn socket_file(&self) -> Option<PathBuf> {
        match self {
            #[cfg(unix)]
            Self::Unix(_, path) => Some(path.clone()),
            _ => None,
        }
    }

    fn set_nonblocking(&self) -> io::Result<()> {
        match self {
            Self::Tcp(listener) => listener.set_nonblocking(true),
            #[cfg(unix)]
            Self::Unix(listener, _) => listener.set_nonblocking(true),
            #[cfg(feature = "tls")]
            Self::Tls(listener, _) => listener.set_nonblocking(true),
        }
    }

    fn accept(&self) -> io::Result<Stream> {
        match self {
            Self::Tcp(listener) => accept_tcp(listener).map(Stream::Tcp),
            #[cfg(unix)]
            Self::Unix(listener, _) => listener.accept().map(|(stream, _)| Stream::Unix(stream)),
            #[cfg(feature = "tls")]
            Self::Tls(listener, config) => {
                accept_tcp(listener).map(|stream| Stream::Tls(stream, Arc::clone(config)))
            }
        }
    }
}

fn accept_tcp(listener: &TcpListener) -> io::Result<TcpStream> {
    let (stream, _) = listener.accept()?;
    // Without TCP_NODELAY, a body written after the head waits for the client's delayed ACK,
    // which takes up to 40 ms on Linux. If setting it fails, the connection is most likely
    // already gone, and serving it fails on its own.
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

#[cfg(unix)]
impl std::os::fd::AsFd for Listener {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        match self {
            Self::Tcp(listener) => listener.as_fd(),
            Self::Unix(listener, _) => listener.as_fd(),
            #[cfg(feature = "tls")]
            Self::Tls(listener, _) => listener.as_fd(),
        }
    }
}

#[cfg(unix)]
impl std::os::fd::AsRawFd for Listener {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        std::os::fd::AsFd::as_fd(self).as_raw_fd()
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsSocket for Listener {
    fn as_socket(&self) -> std::os::windows::io::BorrowedSocket<'_> {
        match self {
            Self::Tcp(listener) => listener.as_socket(),
            #[cfg(feature = "tls")]
            Self::Tls(listener, _) => listener.as_socket(),
        }
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsRawSocket for Listener {
    fn as_raw_socket(&self) -> std::os::windows::io::RawSocket {
        std::os::windows::io::AsSocket::as_socket(self).as_raw_socket()
    }
}

/// An accepted connection, on its way to a worker.
pub(crate) enum Stream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
    /// A TCP connection that starts with a TLS handshake, which the worker runs.
    #[cfg(feature = "tls")]
    Tls(TcpStream, Arc<rustls::ServerConfig>),
}

impl Stream {
    /// Whether the connection starts with a TLS handshake.
    pub(crate) fn is_tls(&self) -> bool {
        #[cfg(feature = "tls")]
        if let Self::Tls(..) = self {
            return true;
        }
        false
    }

    /// The address of the client, which only a TCP connection has.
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
        listeners: Vec<Listener>,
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
        if let Err(e) = self.accept(&listeners, control) {
            error!("cannot accept connections: {e}");
        }
        guard
    }

    /// Accepts connections on every listener until the server drains. Each listener is registered
    /// with the poller under its index.
    fn accept(&mut self, listeners: &[Listener], control: &Control) -> io::Result<()> {
        if control.poller.get().is_none() {
            let _ = control.poller.set(Poller::new()?);
        }
        let poller = control.poller.get().expect(crate::NEVER_FAIL);
        for (key, listener) in listeners.iter().enumerate() {
            listener.set_nonblocking()?;
            // SAFETY: every listener is removed from the poller below, before it is dropped.
            unsafe { poller.add(listener, Event::readable(key))? };
            trace!("Accepting connections on {listener:?}");
        }

        let mut events = Events::new();
        let result = 'outer: loop {
            if control.draining.has_fired() {
                break Ok(());
            }
            events.clear();
            match poller.wait(&mut events, None) {
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => break Err(e),
            }
            // A wake-up from the shutdown has no event, so only listeners come up here.
            for key in events.iter().map(|event| event.key) {
                let Some(listener) = listeners.get(key) else {
                    continue;
                };
                if !self.accept_ready(listener) {
                    break 'outer Ok(());
                }
                if let Err(e) = poller.modify(listener, Event::readable(key)) {
                    break 'outer Err(e);
                }
            }
        };
        for listener in listeners {
            poller.delete(listener)?;
        }
        result
    }

    fn accept_ready(&mut self, listener: &Listener) -> bool {
        loop {
            match listener.accept() {
                Ok(stream) => {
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
        assert!(acceptor.accept_ready(&Listener::Tcp(listener)));

        #[allow(irrefutable_let_patterns)]
        let Stream::Tcp(stream) = inboxes[0].try_recv().unwrap() else {
            panic!("not a TCP connection");
        };
        assert!(stream.nodelay().unwrap());
    }

    #[cfg(unix)]
    mod unix {
        use std::{fs, os::unix::net::UnixListener, path::PathBuf};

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
            listener.set_nonblocking().unwrap();
            let _client = UnixStream::connect(&path).unwrap();

            let (mut acceptor, mut inboxes) = channels(1);
            assert!(acceptor.accept_ready(&listener));
            let stream = inboxes[0].try_recv().unwrap();
            assert!(matches!(stream, Stream::Unix(_)));
            assert_eq!(stream.peer_addr(), None);
            fs::remove_file(path).unwrap();
        }

        #[test]
        fn a_socket_file_that_nothing_listens_on_is_replaced() {
            let path = socket_path("stale");
            drop(UnixListener::bind(&path).unwrap());
            assert!(path.exists());

            let _listener = bind_unix_socket(&path).unwrap();
            assert!(UnixStream::connect(&path).is_ok());
            fs::remove_file(path).unwrap();
        }

        #[test]
        fn the_socket_of_a_running_server_is_kept() {
            let path = socket_path("live");
            let _running = UnixListener::bind(&path).unwrap();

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
