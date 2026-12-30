use crate::{control::Control, runtime};
use futures::channel::mpsc as futures_mpsc;
use mio::{Events, Interest, Poll, Token, Waker, event::Source, net::TcpListener};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use std::os::unix::fs::FileTypeExt;
use std::{
    fmt, io,
    net::{SocketAddr, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};
use tracing::{error, info};

#[cfg(feature = "tls")]
use std::sync::Arc;

#[cfg(unix)]
use mio::net::UnixListener;
#[cfg(unix)]
use std::{
    fs,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
};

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
    socket.set_nonblocking(true)?;
    Ok(TcpListener::from_std(socket.into()))
}

/// Listens on the Unix socket at `path`.
#[cfg(unix)]
pub(super) fn bind_unix(path: &Path) -> UnixListener {
    let bind_unix_socket = || -> io::Result<UnixListener> {
        let stale_socket = fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.file_type().is_socket())
            && UnixStream::connect(path)
                .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused);
        if stale_socket {
            fs::remove_file(path)?;
        }
        let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
        socket.bind(&socket2::SockAddr::unix(path)?)?;
        socket.listen(BACKLOG)?;
        socket.set_nonblocking(true)?;
        Ok(UnixListener::from_std(socket.into()))
    };

    bind_unix_socket().unwrap_or_else(|e| panic!("cannot listen on {}: {e}", path.display()))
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

// Accepts through socket2, and leaves the blocking mode to each runtime, which sets the one it
// needs when it takes the stream (see `runtime::connection`).
fn accept_tcp(listener: &TcpListener) -> io::Result<TcpStream> {
    let stream = TcpStream::from(SockRef::from(listener).accept()?.0);
    // Without TCP_NODELAY, a body written after the head waits for the client's delayed ACK.
    // See https://github.com/tower-rs/tower-http/issues/352.
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// The address as a URL, for the log line that the server writes when it starts.
impl fmt::Display for Listener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let addr = |listener: &TcpListener| match listener.local_addr() {
            Ok(addr) => addr.to_string(),
            Err(_) => "an unknown address".to_owned(),
        };
        match self {
            Self::Tcp(listener) => write!(f, "http://{}", addr(listener)),
            #[cfg(unix)]
            Self::Unix(_, path) => write!(f, "unix:{}", path.display()),
            #[cfg(feature = "tls")]
            Self::Tls(listener, _) => write!(f, "https://{}", addr(listener)),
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

/// Makes one channel per worker: the acceptor keeps the senders and each worker gets an inbox.
pub(super) fn channels(n: usize) -> (Acceptor, Vec<Inbox>) {
    let (workers, inboxes) = (0..n).map(|_| futures_mpsc::unbounded()).unzip();
    (Acceptor { workers, next: 0 }, inboxes)
}

impl Acceptor {
    pub(super) fn run(
        mut self,
        mut listeners: Vec<Listener>,
        ready_rx: mpsc::Receiver<()>,
        control: &Control,
    ) {
        let n = self.workers.len();
        let started = ready_rx.iter().take(n).count();
        if started < n {
            error!(
                target: "monet::server",
                "{} of {n} workers failed to start; shutting down",
                n - started
            );
            control.force_shutdown();
            return;
        }

        for listener in &listeners {
            info!(target: "monet::server", "listening on {listener}");
        }
        info!(target: "monet::server", "started {n} worker(s) on {}", runtime::RUNTIME_NAME);
        control.mark_workers_ready();

        if let Err(e) = self.accept(&mut listeners, control) {
            error!(target: "monet::server", "cannot accept connections: {e}");
        }
    }

    /// Accepts connections on every listener until a shutdown is triggered. Each listener is
    /// registered with mio's `Poll` under its index.
    fn accept(&mut self, listeners: &mut [Listener], control: &Control) -> io::Result<()> {
        let mut poll = Poll::new()?;

        for (key, listener) in listeners.iter_mut().enumerate() {
            poll.registry()
                .register(listener.source(), Token(key), Interest::READABLE)?;
        }

        let shutdown_token = Token(usize::MAX);
        control.set_shutdown_waker(Waker::new(poll.registry(), shutdown_token)?);

        let mut events = Events::with_capacity(listeners.len() + 1);
        let mut ready: Vec<usize> = Vec::new();
        let mut failed: Vec<usize> = Vec::new();
        loop {
            if control.is_shutdown_triggered() {
                return Ok(());
            }

            // Readiness is edge-triggered, so a previously failed listener won't be notified again
            // unless a new connection arrives. To accept the connections still waiting, set the timeout
            // to 0 so poll() returns immediately and listener.accept() can be retried.
            let timeout: Option<Duration> = (!failed.is_empty()).then_some(Duration::ZERO);

            // Sleep until:
            //  - a listener has a connection,
            //  - the shutdown waker fires,
            //  - a signal fired
            // Or returns without sleeping when there are failed listeners waiting to retry.
            match poll.poll(&mut events, timeout) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }

            ready.extend(events.iter().map(|event| event.token().0));
            // All failed events are moved into ready, and the list is cleared up.
            ready.append(&mut failed);
            for key in ready.drain(..) {
                let Some(listener) = listeners.get(key) else {
                    continue;
                };

                loop {
                    match listener.accept() {
                        Ok(stream) => {
                            if !self.dispatch(stream) {
                                return Ok(());
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::ConnectionAborted
                                    | io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::Interrupted
                            ) => {}
                        Err(e) => {
                            error!(target: "monet::server", "accept error: {e}");
                            thread::sleep(Duration::from_millis(500));
                            failed.push(key);
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Sends the connection to the workers in turn. A worker failed to receive is removed from the
    /// list, and the next one gets the connection. Returns false when no worker is left.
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        pub(super) static FAIL_NEXT_ACCEPT: Cell<bool> = const { Cell::new(false) };
    }

    /// Runs the accept loop on `listener` until a stream reaches the worker, or 5 seconds pass.
    fn accept_one(listener: Listener) -> Option<Stream> {
        let control = Control::new();
        let (mut acceptor, mut inboxes) = channels(1);
        let mut inbox = inboxes.remove(0);
        let stopper = thread::spawn({
            let control = control.clone();
            move || {
                let stream = (0..500).find_map(|_| {
                    thread::sleep(Duration::from_millis(10));
                    inbox.try_recv().ok()
                });
                control.trigger_shutdown();
                stream
            }
        });
        acceptor.accept(&mut [listener], &control).unwrap();
        stopper.join().unwrap()
    }

    #[test]
    fn a_listener_whose_accept_failed_is_retried_without_a_new_event() {
        let listener = bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();

        // The failed accept uses up the only readiness event, so only the retry can accept.
        FAIL_NEXT_ACCEPT.set(true);
        assert!(accept_one(Listener::Tcp(listener)).is_some());
    }

    #[test]
    fn accepted_connections_have_tcp_nodelay_set() {
        let listener = bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();

        let Some(Stream::Tcp(stream)) = accept_one(Listener::Tcp(listener)) else {
            panic!("no TCP connection");
        };
        assert!(stream.nodelay().unwrap());
    }

    #[cfg(unix)]
    mod unix {
        use std::{fs, path::PathBuf};

        use super::{super::*, accept_one};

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

            let stream = accept_one(listener).unwrap();
            assert!(matches!(stream, Stream::Unix(_)));
            assert_eq!(stream.peer_addr(), None);
            fs::remove_file(path).unwrap();
        }

        #[test]
        fn a_socket_file_that_nothing_listens_on_is_replaced() {
            let path = socket_path("stale");
            drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
            assert!(path.exists());

            let _listener = bind_unix(&path);
            assert!(UnixStream::connect(&path).is_ok());
            fs::remove_file(path).unwrap();
        }
    }
}
