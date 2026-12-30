#[cfg(unix)]
use std::path::PathBuf;
use std::{
    future::Future,
    marker::PhantomData,
    net::{SocketAddr, ToSocketAddrs},
    num::NonZeroUsize,
    panic::Location,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use tracing::{debug, info, trace};

use self::task::{IntoServerTask, PendingTask, PendingTasks};
use crate::{
    Router,
    acceptor::{self, Listener},
    control::{Control, ShutdownSignal, watch_custom_signal, watch_os_signal},
    runtime,
    state::State,
    worker,
};

mod task;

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

/// Typestate markers for `Server`.
/// Calling `run` on a server with nothing to listen on is a compile error.
pub struct Unbound;
pub struct Bound;

#[diagnostic::on_unimplemented(
    message = "this server has no address to listen on",
    label = "call `.bind(addr)` or `.bind_unix(path)` before `.run()`"
)]
pub trait IsBound {}

impl IsBound for Bound {}

#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an address that a server can listen on",
    label = "expected a TCP address, such as `\"127.0.0.1:9527\"` or `(\"::1\", 9527)`"
)]
pub trait ListenAddr: ToSocketAddrs {}

impl<A: ToSocketAddrs> ListenAddr for A {}

fn resolve(addr: impl ToSocketAddrs, method: &str) -> Vec<SocketAddr> {
    match addr.to_socket_addrs() {
        Ok(addrs) => addrs.collect(),
        Err(e) => panic!("cannot resolve the address passed to `{method}`: {e}"),
    }
}

enum Listen {
    Tcp(Vec<SocketAddr>),
    #[cfg(unix)]
    Unix(PathBuf),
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
pub struct SyncFactoryMarker;

#[doc(hidden)]
pub struct AsyncFactoryMarker;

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

impl<R, F> AppFactory<SyncFactoryMarker> for F
where
    R: IntoApp,
    F: Send + Sync + 'static + Fn() -> R,
{
    type App = R;

    fn build(&self) -> impl Future<Output = R> {
        std::future::ready(self())
    }
}

impl<R, F> AppFactory<AsyncFactoryMarker> for F
where
    R: IntoApp,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    type App = R;

    fn build(&self) -> impl Future<Output = R> {
        self()
    }
}

#[doc = include_str!("docs/server.md")]
pub struct Server<F, A = Unbound, M = SyncFactoryMarker, B = ()> {
    factory: Arc<F>,
    listen: Vec<Listen>,
    workers: usize,
    control: Control,
    shutdown_signal: ShutdownSignal,
    shutdown_timeout: Duration,
    conn_config: worker::ConnectionConfig,
    tasks: B,
    _marker: PhantomData<fn() -> (A, M)>,
}

impl<F, M> Server<F, Unbound, M>
where
    F: AppFactory<M>,
{
    #[doc = include_str!("docs/server/new.md")]
    pub fn new(factory: F) -> Self {
        Self {
            factory: Arc::new(factory),
            listen: Vec::new(),
            workers: 0,
            control: Control::new(),
            shutdown_signal: ShutdownSignal::Os,
            shutdown_timeout: Duration::from_secs(30),
            conn_config: worker::ConnectionConfig {
                header_read_timeout: Some(Duration::from_secs(30)),
                max_header_size: None,
                #[cfg(feature = "http2")]
                http2_max_concurrent_streams: 200,
                #[cfg(feature = "http2")]
                http2_keep_alive: Some(Duration::from_secs(60)),
            },
            tasks: (),
            _marker: PhantomData,
        }
    }
}

impl<F, A, M, B> Server<F, A, M, B>
where
    F: AppFactory<M>,
    B: PendingTasks,
{
    #[doc = include_str!("docs/server/bind.md")]
    pub fn bind<A2>(mut self, addr: A2) -> Server<F, Bound, M, B>
    where
        A2: ListenAddr,
    {
        let addrs = resolve(addr, "bind");
        self.listen.push(Listen::Tcp(addrs));
        self.into_bound()
    }

    #[doc = include_str!("docs/server/bind_tls.md")]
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

    #[doc = include_str!("docs/server/bind_unix.md")]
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
            shutdown_signal: self.shutdown_signal,
            shutdown_timeout: self.shutdown_timeout,
            conn_config: self.conn_config,
            tasks: self.tasks,
            _marker: PhantomData,
        }
    }

    /// Sets the number of workers.
    ///
    /// By default, the server starts one worker for each CPU the process may use, so a container
    /// with a CPU quota gets as many workers as its quota allows. When the workers fit the
    /// machine's cores and there's no quota, each worker is pinned to a core of its own, so it
    /// keeps its CPU cache warm. Under a quota, pinning would put all the containers on a machine
    /// onto the same first few cores, so the workers run unpinned. A different number helps on a
    /// machine that runs other services too. Each worker is a thread with its own runtime, and
    /// serves the connections the server hands it from start to end.
    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }

    /// Sets how long a graceful stop waits before it stops whatever is left, 30 seconds by default.
    ///
    /// On `SIGINT` or `SIGTERM`, such as from `Ctrl+C` or a container that stops, the server stops
    /// accepting connections, lets the requests in flight finish, and waits for worker tasks and
    /// server tasks. A second signal stops it right away. A signal that arrives before every worker
    /// has started ends the process at once, since a graceful stop would wait for an app factory
    /// that may never return.
    ///
    /// [`Server::shutdown_signal`], [`Server::disable_signal`] and
    /// [`Server::control`] change what starts the stop.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// Sets how long a client may take to send the headers of a request, 30 seconds by default.
    ///
    /// A slower client, whether by accident or to hold connections open, is disconnected without a
    /// response. The clock also runs while a kept-alive connection waits for its next request, so
    /// idle connections get closed after that time too. `None` turns the limit off. On a
    /// [`Server::bind_tls`] listener, the limit covers the TLS handshake as well. An
    /// HTTP/2 connection, which sends its requests side by side, is closed once it has had no
    /// request in flight for that long, and a request that takes longer keeps it open.
    pub fn header_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.conn_config.header_read_timeout = timeout.into();
        self
    }

    /// Sets how large a request's headers may be, all together, in bytes.
    ///
    /// A request with larger ones gets `431 Request Header Fields Too Large`. Raise it for clients
    /// that send large cookies or tokens, or lower it to save memory. Without it, the limit is
    /// about 400 KB for HTTP/1.1, which is also as high as it goes, and 16 KB for HTTP/2. HTTP/1.1
    /// also counts the request line, and HTTP/2 adds 32 bytes for each header.
    pub fn max_header_size(mut self, bytes: usize) -> Self {
        self.conn_config.max_header_size = Some(bytes);
        self
    }

    /// Sets how many requests one HTTP/2 connection may have in flight at once, 200 by default. It
    /// needs the `http2` feature.
    ///
    /// The server tells each client the limit, and a client at the limit waits for one request to
    /// finish before it sends the next. All the requests of a connection run on one worker, so a
    /// lower limit keeps one busy client from crowding out the worker's other connections.
    #[cfg(feature = "http2")]
    pub fn http2_max_concurrent_streams(mut self, max: u32) -> Self {
        self.conn_config.http2_max_concurrent_streams = max;
        self
    }

    /// Sets how often the server pings an HTTP/2 client, 60 seconds by default. It needs the
    /// `http2` feature.
    ///
    /// A client that sends nothing, not even the answer to the ping, before the same time passes
    /// again is disconnected, and its handlers are dropped. This catches clients that went away
    /// without closing the connection while a request is in flight, such as a phone that lost its
    /// network during a quiet gRPC stream. `None` turns the pings off.
    #[cfg(feature = "http2")]
    pub fn http2_keep_alive(mut self, interval: impl Into<Option<Duration>>) -> Self {
        self.conn_config.http2_keep_alive = interval.into();
        self
    }

    /// Stops handling `SIGINT` and `SIGTERM`, and leaves them to the rest of the process.
    ///
    /// That helps in tests and in apps that handle signals themselves.
    pub fn disable_signal(mut self) -> Self {
        if let ShutdownSignal::Os = self.shutdown_signal {
            self.shutdown_signal = ShutdownSignal::None;
        }
        self
    }

    /// Stops the server gracefully when an async closure or `async fn` returns, in place of
    /// `SIGINT` and `SIGTERM`.
    ///
    /// It runs on a thread of its own, inside that thread's runtime, so its future doesn't need to
    /// be `Send`, and it can use the runtime's signal and timer futures. See
    /// [`Server::shutdown_timeout`] for what a graceful stop does.
    pub fn shutdown_signal(mut self, signal: impl AsyncFnOnce() + Send + 'static) -> Self {
        self.shutdown_signal =
            ShutdownSignal::Custom(Box::new(move || Box::pin(async move { signal().await })));
        self
    }

    #[doc = include_str!("docs/server/spawn.md")]
    #[track_caller]
    pub fn spawn<T, K>(self, task: T) -> Server<F, A, M, (B, PendingTask<T, K>)>
    where
        T: IntoServerTask<K>,
    {
        Server {
            factory: self.factory,
            listen: self.listen,
            workers: self.workers,
            control: self.control,
            shutdown_signal: self.shutdown_signal,
            shutdown_timeout: self.shutdown_timeout,
            conn_config: self.conn_config,
            tasks: (
                self.tasks,
                PendingTask(task, Location::caller(), PhantomData),
            ),
            _marker: PhantomData,
        }
    }

    #[doc = include_str!("docs/server/control.md")]
    pub fn control(&self) -> Control {
        self.control.clone()
    }

    /// Starts the server, and blocks the calling thread until the server has stopped.
    ///
    /// A server with nothing to listen on doesn't even compile, because only the `bind` methods
    /// make `run` available.
    pub fn run(self)
    where
        A: IsBound,
    {
        let available = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let cores = core_affinity::get_core_ids().unwrap_or_default();
        let core_ids = worker_cores(self.workers, available, &cores);

        let app_factory = async move || self.factory.build().await;

        let listeners: Vec<Listener> = self.listen.iter().map(Listen::bind).collect();
        let socket_files: Vec<PathBuf> = listeners
            .iter()
            .filter_map(acceptor::Listener::socket_file)
            .collect();

        // Named, so the guard keeps this server in the OS signal handler's list until `run` ends.
        let _os_signal = match self.shutdown_signal {
            ShutdownSignal::Os => Some(watch_os_signal(&self.control)),
            ShutdownSignal::Custom(signal) => {
                watch_custom_signal(signal, &self.control);
                None
            }
            ShutdownSignal::None => None,
        };

        spawn_workers(
            core_ids,
            listeners,
            &Arc::new(app_factory),
            self.tasks,
            &self.control,
            self.shutdown_timeout,
            self.conn_config,
        );
        self.control.trigger_shutdown();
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
    tasks: B,
    control: &Control,
    timeout: Duration,
    conn_config: worker::ConnectionConfig,
) where
    B: PendingTasks,
    R: IntoApp,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    let (acceptor, inboxes) = acceptor::channels(core_ids.len());
    let (ready_tx, ready_rx) = mpsc::channel();

    thread::scope(|scope| {
        for (worker_id, (core_id, inbox)) in core_ids.into_iter().zip(inboxes).enumerate() {
            let factory = Arc::clone(factory);
            let ready_tx = ready_tx.clone();

            let thread = thread::Builder::new().name(format!("monet-worker-{worker_id}"));
            let spawned = thread.spawn_scoped(scope, move || {
                trace!(
                    target: "monet::worker",
                    "worker {worker_id} starts on core {:?}",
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

                let app = worker::run(
                    worker_id,
                    async move { factory().await },
                    inbox,
                    ready_tx,
                    control,
                    timeout,
                    conn_config,
                );
                runtime::block_on(app);
                debug!(target: "monet::worker", "worker {worker_id} stopped");
            });
            spawned.expect("should start a worker thread");
        }
        drop(ready_tx);

        let accept = move || {
            acceptor.run(listeners, ready_rx, control);
            if control.is_shutdown_triggered() && !control.is_shutdown_forced() {
                info!(
                    target: "monet::server",
                    "stopped accepting connections; waiting up to {:?} for open ones and tasks",
                    timeout
                );
            }
        };

        if tasks.is_empty() {
            accept()
        } else {
            let acceptor = scope.spawn(accept);
            self::task::run(tasks, control, timeout);
            acceptor
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        }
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
