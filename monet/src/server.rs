#[cfg(unix)]
use std::path::PathBuf;
use std::{
    future::Future,
    marker::PhantomData,
    net::{SocketAddr, ToSocketAddrs},
    num::NonZeroUsize,
    panic::Location,
    pin::Pin,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use futures_concurrency::future::Race;
use futures_util::FutureExt;
use tracing::{debug, info, trace};

use crate::{
    Router, acceptor,
    job::{self, Job, ServerJob, ServerJobs},
    runtime,
    shutdown::{Control, Shutdown, ShutdownHandle},
    state::State,
    worker,
};

const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(feature = "http2")]
const DEFAULT_HTTP2_MAX_CONCURRENT_STREAMS: u32 = 200;

#[diagnostic::on_unimplemented(
    message = "a server factory must return `Router`, `(Router, State)` or `(State, Router)`",
    note = "build the state with `State::new().add(a).add(b)` and return `(router, state)`"
)]
pub trait IntoApp: 'static {
    fn into_app(self) -> (Router, State);
}

impl IntoApp for Router {
    fn into_app(self) -> (Router, State) {
        (self, State::new())
    }
}

impl IntoApp for (Router, State) {
    fn into_app(self) -> (Router, State) {
        self
    }
}

impl IntoApp for (State, Router) {
    fn into_app(self) -> (Router, State) {
        let (state, router) = self;
        (router, state)
    }
}

/// A server that has nothing to listen on yet: call [`Server::bind`] or [`Server::bind_unix`].
pub struct Unbound;

/// A server with at least one address or socket to listen on.
pub struct Bound;

/// Implemented by [`Bound`] only, so that `run` on a server without an address gets this message.
#[diagnostic::on_unimplemented(
    message = "this server has no address to listen on",
    label = "call `.bind(addr)` or `.bind_unix(path)` before `.run()`"
)]
pub trait IsBound {}

impl IsBound for Bound {}

/// An address that [`Server::bind`] can listen on: anything that implements [`ToSocketAddrs`],
/// such as `"127.0.0.1:9527"` or `("::1", 9527)`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an address that a server can listen on",
    label = "expected a TCP address, such as `\"127.0.0.1:9527\"` or `(\"::1\", 9527)`"
)]
pub trait ListenAddr: ToSocketAddrs {}

impl<A: ToSocketAddrs> ListenAddr for A {}

/// Resolves the address passed to `method`, panicking if it can't be resolved.
fn resolve(addr: impl ToSocketAddrs, method: &str) -> Vec<SocketAddr> {
    match addr.to_socket_addrs() {
        Ok(addrs) => addrs.collect(),
        Err(e) => panic!("cannot resolve the address passed to `{method}`: {e}"),
    }
}

/// One thing that the server listens on, bound when it starts.
enum Listen {
    /// The addresses that one call to `bind` resolved to; the first that can be bound is used.
    Tcp(Vec<SocketAddr>),
    #[cfg(unix)]
    Unix(PathBuf),
    /// The addresses of one call to `bind_tls`, and the TLS configuration of their connections.
    #[cfg(feature = "tls")]
    Tls(Vec<SocketAddr>, Arc<rustls::ServerConfig>),
}

impl Listen {
    fn bind(&self) -> acceptor::Listener {
        match self {
            Self::Tcp(addrs) => acceptor::Listener::Tcp(acceptor::bind_any(addrs)),
            #[cfg(unix)]
            Self::Unix(path) => acceptor::Listener::Unix(acceptor::bind_unix(path), path.clone()),
            #[cfg(feature = "tls")]
            Self::Tls(addrs, config) => {
                acceptor::Listener::Tls(acceptor::bind_any(addrs), Arc::clone(config))
            }
        }
    }
}

#[doc(hidden)]
pub struct SyncFactory;

#[doc(hidden)]
pub struct AsyncFactory;

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "a server factory must be a closure returning `Router`, `(Router, State)` or \
               `(State, Router)`",
    note = "it may be a plain closure (`|| router`) or an async one (`async || (router, state)`)",
    note = "build the state with `State::new().add(a).add(b)`"
)]
pub trait AppFactory<M>: Send + Sync + 'static {
    type App: IntoApp;

    fn build(&self) -> impl Future<Output = Self::App>;
}

impl<R, F> AppFactory<SyncFactory> for F
where
    R: IntoApp,
    F: Send + Sync + 'static + Fn() -> R,
{
    type App = R;

    fn build(&self) -> impl Future<Output = R> {
        std::future::ready(self())
    }
}

impl<R, F> AppFactory<AsyncFactory> for F
where
    R: IntoApp,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    type App = R;

    fn build(&self) -> impl Future<Output = R> {
        self()
    }
}

pub struct Server<F, A = Unbound, M = SyncFactory, B = ()> {
    factory: Arc<F>,
    listen: Vec<Listen>,
    workers: usize,
    control: Arc<Control>,
    signals: bool,
    shutdown_signal: Option<ShutdownSignal>,
    shutdown_timeout: Duration,
    connections: worker::ConnectionConfig,
    jobs: B,
    _marker: PhantomData<fn() -> (A, M)>,
}

type ShutdownSignal = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()>>> + Send>;

impl<F, M> Server<F, Unbound, M>
where
    F: AppFactory<M>,
{
    pub fn new(factory: F) -> Self {
        Self {
            factory: Arc::new(factory),
            listen: Vec::new(),
            workers: 0,
            control: Control::new(),
            signals: true,
            shutdown_signal: None,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            connections: worker::ConnectionConfig {
                header_read_timeout: Some(DEFAULT_HEADER_READ_TIMEOUT),
                #[cfg(feature = "http2")]
                http2_max_concurrent_streams: DEFAULT_HTTP2_MAX_CONCURRENT_STREAMS,
            },
            jobs: (),
            _marker: PhantomData,
        }
    }
}

impl<F, A, M, B> Server<F, A, M, B>
where
    F: AppFactory<M>,
    B: ServerJobs,
{
    /// Listens on a TCP address. If `addr` resolves to several addresses, as `"localhost:9527"`
    /// does to `127.0.0.1` and `::1`, the server listens on the first one that it can bind.
    ///
    /// Each call adds an address, and the server serves all of them, together with the sockets of
    /// [`bind_unix`](Self::bind_unix). Bind `127.0.0.1` and `::1` separately, for example, to accept clients on both IPv4 and IPv6. The server fails to start if any of them can't be
    /// bound.
    ///
    /// With the `http2` feature, a client that opens the connection with HTTP/2's preface gets
    /// HTTP/2 without TLS (h2c), and any other gets HTTP/1.1. Clients that know that the server
    /// speaks HTTP/2 do that, such as gRPC clients and proxies that are set up for it; browsers
    /// use HTTP/2 only over TLS, through `bind_tls`.
    ///
    /// # Panics
    ///
    /// Panics if `addr` can't be resolved.
    pub fn bind<A2>(mut self, addr: A2) -> Server<F, Bound, M, B>
    where
        A2: ListenAddr,
    {
        let addrs = resolve(addr, "bind");
        self.listen.push(Listen::Tcp(addrs));
        self.into_bound()
    }

    /// Listens on a TCP address for HTTPS: each connection starts with a TLS handshake, with the
    /// certificate and the settings of `config`. The address resolves as for [`bind`](Self::bind),
    /// and each call adds a listener in the same way, so a server can serve HTTPS on one port and
    /// plain HTTP on another.
    ///
    /// The client and the server pick the HTTP version during the handshake, from the protocols
    /// in `config.alpn_protocols`: a client that offers HTTP/2, as browsers do, gets HTTP/2, and
    /// any other gets HTTP/1.1. If the list is empty, the server offers HTTP/2 and HTTP/1.1, in
    /// that order. Set it to `[b"http/1.1".to_vec()]` to serve only HTTP/1.1. WebSockets need
    /// HTTP/1.1, and browsers open a separate HTTP/1.1 connection for them.
    ///
    /// A handshake must finish within the [`header_read_timeout`](Self::header_read_timeout).
    /// One that fails or takes longer closes its connection, and the server logs it at the debug
    /// level, since clients that reject a certificate cause it too.
    ///
    /// `config` comes from the [`rustls`] that monet re-exports, which needs a
    /// crypto provider: enable `rustls`'s `aws_lc_rs` or `ring` feature in the app, or build the
    /// configuration with `ServerConfig::builder_with_provider`. The `tls` example shows how to
    /// load a certificate and its key from PEM files.
    ///
    /// # Panics
    ///
    /// Panics if `addr` can't be resolved.
    #[cfg(feature = "tls")]
    pub fn bind_tls<A2>(
        mut self,
        addr: A2,
        mut config: rustls::ServerConfig,
    ) -> Server<F, Bound, M, B>
    where
        A2: ListenAddr,
    {
        let addrs = resolve(addr, "bind_tls");
        if config.alpn_protocols.is_empty() {
            config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        }
        self.listen.push(Listen::Tls(addrs, Arc::new(config)));
        self.into_bound()
    }

    /// Listens on a Unix socket at `path`. A reverse proxy on the same machine can reach the
    /// server through the socket's file, and the file's permissions decide who else can. Requests
    /// that arrive on it have no [`peer_addr`](crate::Request::peer_addr).
    ///
    /// Each call adds a socket, and the server serves all of them, together with the addresses of
    /// [`bind`](Self::bind). A socket file that a stopped server left behind is replaced. The
    /// server fails to start if another server is listening on `path`, or if `path` is a file
    /// that isn't a socket. It removes the socket file when it stops. With the `http2` feature, it
    /// serves HTTP/2 to clients that open with its preface, as [`bind`](Self::bind) does.
    #[cfg(unix)]
    pub fn bind_unix(mut self, path: impl Into<PathBuf>) -> Server<F, Bound, M, B> {
        self.listen.push(Listen::Unix(path.into()));
        self.into_bound()
    }

    fn into_bound(self) -> Server<F, Bound, M, B> {
        Server {
            factory: self.factory,
            listen: self.listen,
            workers: self.workers,
            control: self.control,
            signals: self.signals,
            shutdown_signal: self.shutdown_signal,
            shutdown_timeout: self.shutdown_timeout,
            connections: self.connections,
            jobs: self.jobs,
            _marker: PhantomData,
        }
    }

    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }

    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// How long a client may take to send the headers of a request, 30 seconds by default. A
    /// client that is slower, whether by accident or to hold connections open, is disconnected
    /// without a response. The time also runs while a kept-alive connection waits for its next
    /// request, so an idle connection is closed after it too. `None` turns the limit off.
    ///
    /// On a `bind_tls` listener, the limit also applies to the TLS handshake. An HTTP/2
    /// connection, which sends its requests side by side, is closed once it has had no request in
    /// flight for as long; a request that takes longer keeps it open.
    pub fn header_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.connections.header_read_timeout = timeout.into();
        self
    }

    /// How many requests one HTTP/2 connection may have in flight at once, 200 by default. The
    /// server tells each client the limit, and a client that has that many waits for one to
    /// finish before it sends the next. All the requests of a connection run on one worker, so a
    /// lower limit keeps one busy client from crowding out the worker's other connections.
    #[cfg(feature = "http2")]
    pub fn http2_max_concurrent_streams(mut self, max: u32) -> Self {
        self.connections.http2_max_concurrent_streams = max;
        self
    }

    pub fn disable_signals(mut self) -> Self {
        self.signals = false;
        self
    }

    /// Stops the server gracefully when the future of `signal` resolves, instead of on SIGINT
    /// and SIGTERM. `signal` is an async closure or an `async fn`, such as
    /// `.shutdown_signal(stop_trigger)`. It is called on a thread of its own, inside that thread's
    /// runtime, so its future needn't be `Send`, and it can create the runtime's signal and timer
    /// futures.
    pub fn shutdown_signal(mut self, signal: impl AsyncFnOnce() + Send + 'static) -> Self {
        self.signals = false;
        self.shutdown_signal = Some(Box::new(move || Box::pin(async move { signal().await })));
        self
    }

    /// Runs `job` alongside the server, once every worker has started. A job is a future, an async
    /// closure without arguments, or one that takes the server's `&ShutdownHandle`. Jobs run on the
    /// thread that calls `run`, so they needn't be `Send` or `'static`, and a graceful stop waits
    /// for them.
    #[track_caller]
    pub fn job<J, K>(self, job: J) -> Server<F, A, M, (B, Job<J, K>)>
    where
        J: ServerJob<K>,
    {
        Server {
            factory: self.factory,
            listen: self.listen,
            workers: self.workers,
            control: self.control,
            signals: self.signals,
            shutdown_signal: self.shutdown_signal,
            shutdown_timeout: self.shutdown_timeout,
            connections: self.connections,
            jobs: (self.jobs, Job(job, Location::caller(), PhantomData)),
            _marker: PhantomData,
        }
    }

    pub fn shutdown_handle(&self) -> ShutdownHandle {
        ShutdownHandle(Arc::clone(&self.control))
    }

    pub fn run(self)
    where
        A: IsBound,
    {
        let available = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let cores = core_affinity::get_core_ids().unwrap_or_default();
        let core_ids = worker_cores(self.workers, available, &cores);

        let factory = self.factory;
        let app_factory = async move || factory.build().await;

        let listeners: Vec<_> = self.listen.iter().map(Listen::bind).collect();
        let socket_files: Vec<_> = listeners
            .iter()
            .filter_map(acceptor::Listener::socket_file)
            .collect();

        if let Some(signal) = self.shutdown_signal {
            let shutdown = ShutdownHandle(Arc::clone(&self.control));
            thread::spawn(move || {
                let stopped = shutdown.started();
                let signal = signal();
                if runtime::block_on((signal.map(|_| true), stopped.map(|_| false)).race()) {
                    info!(
                        target: "monet::server",
                        "the shutdown signal fired; stopping gracefully"
                    );
                    shutdown.start();
                }
            });
        }

        let shutdown = Shutdown {
            control: self.control,
            signals: self.signals,
            timeout: self.shutdown_timeout,
        };
        spawn_workers(
            core_ids,
            listeners,
            &Arc::new(app_factory),
            self.jobs,
            &shutdown,
            self.connections,
        );
        shutdown.control.draining.fire();
        for path in socket_files {
            let _ = std::fs::remove_file(path);
        }
        info!(target: "monet::server", "stopped");
    }
}

fn worker_cores(
    workers: usize,
    available: usize,
    cores: &[core_affinity::CoreId],
) -> Vec<Option<core_affinity::CoreId>> {
    let count = if workers > 0 { workers } else { available };
    let should_pin = count <= cores.len() && available >= cores.len();
    (0..count).map(|i| should_pin.then(|| cores[i])).collect()
}

fn spawn_workers<R, F, B>(
    core_ids: Vec<Option<core_affinity::CoreId>>,
    listeners: Vec<acceptor::Listener>,
    factory: &Arc<F>,
    jobs: B,
    shutdown: &Shutdown,
    connections: worker::ConnectionConfig,
) where
    B: ServerJobs,
    R: IntoApp,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    let (acceptor, inboxes) = acceptor::channels(core_ids.len());
    let (ready_tx, ready_rx) = mpsc::channel();

    let _signals = thread::scope(|scope| {
        for (id, (core_id, inbox)) in core_ids.into_iter().zip(inboxes).enumerate() {
            let factory = Arc::clone(factory);
            let ready_tx = ready_tx.clone();

            let thread = thread::Builder::new().name(format!("monet-worker-{id}"));
            let spawned = thread.spawn_scoped(scope, move || {
                trace!(
                    target: "monet::worker",
                    "worker {id} starts on core {:?}",
                    core_id.map(|core| core.id)
                );

                if let Some(core_id) = core_id
                    && !core_affinity::set_for_current(core_id)
                {
                    debug!(
                        target: "monet::worker",
                        "Cannot pin worker thread to core {}, it will run unpinned on any CPU",
                        core_id.id
                    );
                }

                worker::run(
                    id,
                    async move { factory().await },
                    inbox,
                    ready_tx,
                    shutdown,
                    connections,
                );
            });
            spawned.expect("cannot start a worker thread");
        }
        drop(ready_tx);

        let accept = move || {
            let guard = acceptor.run(listeners, ready_rx, &shutdown.control, shutdown.signals);
            let control = &shutdown.control;
            if control.draining.has_fired() && !control.forced.has_fired() {
                info!(
                    target: "monet::server",
                    "stopped accepting connections; waiting up to {:?} for open ones and tasks",
                    shutdown.timeout
                );
            }
            guard
        };
        if jobs.is_empty() {
            return accept();
        }
        let acceptor = scope.spawn(accept);
        job::run(jobs, &shutdown.control, shutdown.timeout);
        acceptor
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    });
}

#[cfg(test)]
mod tests {
    use core_affinity::CoreId;

    use super::worker_cores;

    fn ids(cores: &[Option<CoreId>]) -> Vec<Option<usize>> {
        cores.iter().map(|core| core.map(|core| core.id)).collect()
    }

    fn cores(n: usize) -> Vec<CoreId> {
        (0..n).map(|id| CoreId { id }).collect()
    }

    #[test]
    fn by_default_one_worker_runs_per_available_cpu_not_per_core() {
        // A container limited to 2 CPUs on an 8-core machine.
        assert_eq!(ids(&worker_cores(0, 2, &cores(8))).len(), 2);
        assert_eq!(
            ids(&worker_cores(0, 8, &cores(8))),
            (0..8).map(Some).collect::<Vec<_>>()
        );
    }

    #[test]
    fn under_a_cpu_quota_workers_run_unpinned() {
        // Pods on one node share its core list, so pins would put them all on the first cores.
        assert_eq!(ids(&worker_cores(0, 2, &cores(8))), [None, None]);
        assert_eq!(ids(&worker_cores(3, 2, &cores(8))), [None; 3]);
    }

    #[test]
    fn the_number_of_workers_asked_for_is_kept() {
        assert_eq!(
            ids(&worker_cores(3, 8, &cores(8))),
            [Some(0), Some(1), Some(2)]
        );
        assert_eq!(ids(&worker_cores(2, 8, &cores(2))), [Some(0), Some(1)]);
    }

    #[test]
    fn more_workers_than_cores_run_unpinned() {
        assert_eq!(ids(&worker_cores(5, 2, &cores(2))), [None; 5]);
        assert_eq!(ids(&worker_cores(0, 4, &cores(2))), [None; 4]);
    }

    #[test]
    fn without_a_core_list_workers_run_unpinned() {
        assert_eq!(ids(&worker_cores(0, 3, &[])), [None, None, None]);
        assert_eq!(ids(&worker_cores(2, 3, &[])), [None, None]);
    }
}
