use std::{
    convert::Infallible,
    future::Future,
    marker::PhantomData,
    net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    panic::AssertUnwindSafe,
    pin::{Pin, pin},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use futures::{
    channel::oneshot,
    future::{Either, pending, poll_fn, select},
    stream::StreamExt,
};
use futures_concurrency::future::{FutureGroup, Race};
use futures_util::FutureExt;
use hyper::{server::conn::http1, service::service_fn};
use tracing::{error, info, trace, warn};

use crate::{
    Router, acceptor,
    job::{
        IntoJob, JobFut, StartupJob, begin_factory, end_factory, has_queued_jobs, one_worker_job,
        poll_jobs, queue_startup_jobs, set_worker_states,
    },
    router::report_missing,
    runtime,
    shutdown::{Control, ServerHandle},
    state::States,
};

const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

enum Event {
    NewConnection(TcpStream),
    AcceptorStopped,
    RequestProcessed,
    BackgroundJobCompleted,
    Forced,
    DeadlinePassed,
}

/// What a server factory returns: `Router`, `(Router, States)` or `(States, Router)`.
#[diagnostic::on_unimplemented(
    message = "a server factory must return `Router`, `(Router, States)` or `(States, Router)`",
    note = "build the states with `States::new().add(a).add(b)` and return `(router, states)`"
)]
pub trait IntoApp: 'static {
    fn into_app(self) -> (Router, States);
}

impl IntoApp for Router {
    fn into_app(self) -> (Router, States) {
        (self, States::new())
    }
}

impl IntoApp for (Router, States) {
    fn into_app(self) -> (Router, States) {
        self
    }
}

impl IntoApp for (States, Router) {
    fn into_app(self) -> (Router, States) {
        let (states, router) = self;
        (router, states)
    }
}

/// Marker for a server without an address. See [`Server::bind`].
pub struct Unbound;

/// An address to listen on. See [`Server::bind`].
#[diagnostic::on_unimplemented(
    message = "this server has no address to listen on, or `{Self}` is not a usable address",
    label = "call `.bind(addr)` before `.run()`"
)]
pub trait ListenAddr: ToSocketAddrs {}

impl<A: ToSocketAddrs> ListenAddr for A {}

/// Marker: `|| app`.
#[doc(hidden)]
pub struct SyncFactory;

/// Marker: `async || app`.
#[doc(hidden)]
pub struct AsyncFactory;

/// A server factory, sync or async.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "a server factory must be a closure returning `Router`, `(Router, States)` or \
               `(States, Router)`",
    note = "it may be a plain closure (`|| router`) or an async one (`async || (router, states)`)",
    note = "build the states with `States::new().add(a).add(b)`"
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

/// A thread-per-core HTTP server.
///
/// ```ignore
/// monet::Server::new(async || (router(), States::new().add(Db::connect().await)))
///     .bind("0.0.0.0:9527")
///     .run();
/// ```
///
/// The factory runs once on each worker, on that worker's runtime, and returns its router and
/// [`States`] (see [`IntoApp`]). States are per worker and may be `!Send`; the factory must be
/// `Send + Sync`. To share data across workers, capture an `Arc`.
///
/// Before serving, each worker checks that its states cover every handler and middleware, and
/// panics with the missing ones if not.
///
/// SIGINT and SIGTERM stop the server gracefully, and a second signal stops it now. See
/// [`ServerHandle`] for what a graceful stop does, and for stopping the server from code.
pub struct Server<F, A = Unbound, M = SyncFactory> {
    factory: Arc<F>,
    socket_addrs: A,
    workers: usize,
    startup_jobs: Vec<StartupJob>,
    control: Arc<Control>,
    signals: bool,
    shutdown_signal: Option<ShutdownSignal>,
    shutdown_timeout: Duration,
    _marker: PhantomData<fn() -> M>,
}

type ShutdownSignal = Pin<Box<dyn Future<Output = ()> + Send>>;

impl<F, M> Server<F, Unbound, M>
where
    F: AppFactory<M>,
{
    pub fn new(factory: F) -> Self {
        Self {
            factory: Arc::new(factory),
            socket_addrs: Unbound,
            workers: 0,
            startup_jobs: Vec::new(),
            control: Control::new(),
            signals: true,
            shutdown_signal: None,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            _marker: PhantomData,
        }
    }
}

impl<F, A, M> Server<F, A, M>
where
    F: AppFactory<M>,
{
    /// Sets the address to listen on. It is resolved when the server runs.
    pub fn bind<A2>(self, addrs: A2) -> Server<F, A2, M>
    where
        A2: ListenAddr,
    {
        Server {
            factory: self.factory,
            socket_addrs: addrs,
            workers: self.workers,
            startup_jobs: self.startup_jobs,
            control: self.control,
            signals: self.signals,
            shutdown_signal: self.shutdown_signal,
            shutdown_timeout: self.shutdown_timeout,
            _marker: PhantomData,
        }
    }

    /// Number of worker threads. Defaults to (and is capped at) the number of cores.
    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }

    /// How long a graceful stop may take. Defaults to 30 seconds.
    ///
    /// When it has passed, each worker drops the connections and jobs that are still running.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// Leaves SIGINT and SIGTERM alone, for an app that handles signals itself. Stop the server
    /// with a [`ServerHandle`] instead.
    pub fn disable_signals(mut self) -> Self {
        self.signals = false;
        self
    }

    /// Stops the server gracefully when `signal` resolves, instead of on SIGINT and SIGTERM.
    ///
    /// The future runs on a thread of its own, in a runtime of the selected kind, so it can use
    /// [`rt`](crate::rt), such as tokio's signals. The thread ends when the future resolves or the
    /// server stops, whichever comes first. Calling this again replaces the previous future.
    ///
    /// ```ignore
    /// use monet::rt::signal::unix::{SignalKind, signal};
    ///
    /// // Created inside the future, which runs in the runtime that tokio's signals need.
    /// let hangup = async { signal(SignalKind::hangup()).unwrap().recv().await; };
    /// Server::new(factory).bind(addr).shutdown_signal(hangup).run();
    /// ```
    pub fn shutdown_signal(mut self, signal: impl Future<Output = ()> + Send + 'static) -> Self {
        self.signals = false;
        self.shutdown_signal = Some(Box::pin(signal));
        self
    }

    /// A handle to stop this server, from any thread. See [`ServerHandle`].
    pub fn handle(&self) -> ServerHandle {
        ServerHandle(Arc::clone(&self.control))
    }

    /// Runs a job once, on the first worker that is ready, after its factory returns.
    ///
    /// The job takes the same forms as [`spawn`](crate::spawn), and its states are checked before
    /// serving. It doesn't delay serving. The job must be `Send`; its states needn't be.
    ///
    /// ```ignore
    /// Server::new(factory).bind(addr).spawn(async |db: &Db| db.migrate().await).run();
    /// ```
    pub fn spawn<J>(mut self, job: impl IntoJob<J> + Send) -> Self {
        self.startup_jobs.push(one_worker_job(job));
        self
    }

    /// Runs the server, blocking until it has stopped.
    ///
    /// The calling thread accepts the connections and hands them to the workers, round-robin.
    pub fn run(self)
    where
        // A method-level (not impl-level) bound so that rustc reports the custom diagnostic
        // above instead of "method exists but its trait bounds were not satisfied".
        A: ListenAddr,
    {
        let mut core_ids = core_affinity::get_core_ids().expect("no reason to fail");
        if self.workers > 0 && self.workers < core_ids.len() {
            core_ids.truncate(self.workers);
        }

        let factory = self.factory;
        let jobs = self.startup_jobs;
        let app_factory = async move || {
            let app = factory.build().await;
            // Still in the factory phase of this worker: the jobs are queued, and what they
            // need is checked when the factory returns.
            queue_startup_jobs(&jobs);
            app
        };

        // Resolved once, here, so a bad address fails before any worker starts.
        let addrs: Vec<SocketAddr> = self
            .socket_addrs
            .to_socket_addrs()
            .expect("should resolve the address passed to `bind`")
            .collect();
        let listener = acceptor::bind_any(&addrs);
        trace!("Listening on {:?}", listener.local_addr());

        if let Some(signal) = self.shutdown_signal {
            let handle = ServerHandle(Arc::clone(&self.control));
            thread::spawn(move || {
                let stopped = handle.draining();
                if runtime::block_on((signal.map(|_| true), stopped.map(|_| false)).race()) {
                    handle.stop();
                }
            });
        }

        let shutdown = Shutdown {
            control: self.control,
            signals: self.signals,
            timeout: self.shutdown_timeout,
        };
        spawn_workers(core_ids, listener, &Arc::new(app_factory), &shutdown);
        // Also when the server stopped because no worker was left: this ends what waits for it,
        // such as the thread of a shutdown signal.
        shutdown.control.draining.fire();
    }
}

/// How a server stops.
struct Shutdown {
    control: Arc<Control>,
    signals: bool,
    timeout: Duration,
}

fn spawn_workers<R, F>(
    core_ids: Vec<core_affinity::CoreId>,
    listener: TcpListener,
    factory: &Arc<F>,
    shutdown: &Shutdown,
) where
    R: IntoApp,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    let (acceptor, inboxes) = acceptor::channels(core_ids.len());
    // A startup barrier. Each worker gets a clone of the sender and reports through it once it is
    // ready to serve. The acceptor waits for every worker before it hands out any connection.
    let (ready_tx, ready_rx) = mpsc::channel();

    // Kept until every worker has stopped, so that a second signal can still force them.
    let _signals = thread::scope(|scope| {
        for (core_id, inbox) in core_ids.into_iter().zip(inboxes) {
            let factory = Arc::clone(factory);
            let ready = ready_tx.clone();

            scope.spawn(move || {
                trace!("Starting Worker thread {:?} ", core_id.id);

                core_affinity::set_for_current(core_id);

                build_service(async move { factory().await }, inbox, ready, shutdown);
            });
        }
        // The workers hold the only senders from here on. Once each of them has reported or died,
        // the channel disconnects, and the acceptor stops waiting.
        drop(ready_tx);

        // Start to accept and dispatch connections, until the server stops.
        acceptor.run(listener, ready_rx, &shutdown.control, shutdown.signals)
    });
}

fn build_service<R>(
    init: impl Future<Output = R>,
    mut inbox: acceptor::Inbox,
    ready: std::sync::mpsc::Sender<()>,
    shutdown: &Shutdown,
) where
    R: IntoApp,
{
    let app = async {
        // Runs inside the worker's runtime so per-core resources can be created here.
        begin_factory();
        let (router, mut states) = init.await.into_app();
        // Every worker has a handle to its server, unless the factory added one itself.
        if !states.contains::<ServerHandle>() {
            states = states.add(ServerHandle(Arc::clone(&shutdown.control)));
        }
        let startup_problems = end_factory(&states);

        // Fail before serving, with a list of everything that is missing: for the handlers and
        // middlewares, and for the jobs that the factory spawned.
        let mut problems = router.missing(&states);
        problems.extend(startup_problems);
        if !problems.is_empty() {
            panic!("{}", report_missing(problems, &states));
        }

        // Owned by the worker for its whole life. Requests and background jobs both borrow them.
        // The groups below are declared after them, so they are dropped before them.
        set_worker_states(&states);

        let mut jobs: FutureGroup<JobFut<'_>> = FutureGroup::new();
        let mut inflight_requests = FutureGroup::new();

        // Fired when this worker starts to drain. Each connection then closes once it is idle.
        let (drain_tx, drain_rx) = oneshot::channel::<()>();
        let mut drain_tx = Some(drain_tx);
        let drain = drain_rx.shared();
        // Set when the worker starts to drain. Once it passes, the worker stops.
        let mut deadline: Option<Pin<Box<dyn Future<Output = ()>>>> = None;
        let mut forced = pin!(shutdown.control.forced.wait());

        // Tell the acceptor that this worker is ready. A worker that fails the checks above panics
        // before it gets here, and its sender is dropped without sending anything.
        let _ = ready.send(());
        // Drop the sender now rather than at the end of the serving loop. If one worker fails to
        // start while this one keeps its sender, the channel never disconnects. The acceptor would
        // then wait forever for the missing worker, and this worker would wait forever for
        // connections.
        drop(ready);

        loop {
            let draining = deadline.is_some();
            if draining && inflight_requests.is_empty() && jobs.is_empty() && !has_queued_jobs() {
                break;
            }

            let accept_fut = async {
                // A closed inbox yields `None` again at once, so it isn't polled while draining.
                if draining {
                    return pending().await;
                }
                match inbox.next().await {
                    Some(stream) => Event::NewConnection(stream),
                    None => Event::AcceptorStopped,
                }
            };

            let requests_fut = async {
                if !inflight_requests.is_empty() {
                    inflight_requests.next().await;
                    Event::RequestProcessed
                } else {
                    pending().await
                }
            };

            let bg_jobs_fut = async {
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
                Event::BackgroundJobCompleted
            };

            let stop_fut = async {
                let forced = forced.as_mut().map(|_| Event::Forced);
                match deadline.as_mut() {
                    Some(deadline) => {
                        let passed = deadline.as_mut().map(|_| Event::DeadlinePassed);
                        (forced, passed).race().await
                    }
                    None => forced.await,
                }
            };

            match (accept_fut, requests_fut, bg_jobs_fut, stop_fut)
                .race()
                .await
            {
                Event::NewConnection(stream) => {
                    let io = match runtime::connection(stream) {
                        Ok(io) => io,
                        Err(e) => {
                            error!("cannot use an accepted connection: {e}");
                            continue;
                        }
                    };
                    let drain = drain.clone();
                    let service = async {
                        let conn = http1::Builder::new()
                            .keep_alive(true)
                            .serve_connection(
                                io,
                                service_fn(async |req| {
                                    router
                                        .dispatch(&states, req.into())
                                        .map(Ok::<_, Infallible>)
                                        .await
                                }),
                            )
                            .with_upgrades();
                        let conn = pin!(conn);
                        match select(conn, drain).await {
                            Either::Left((result, _)) => result,
                            // An idle connection closes at once. A busy one finishes its request,
                            // with `Connection: close`, and then closes.
                            Either::Right((_, mut conn)) => {
                                conn.as_mut().graceful_shutdown();
                                conn.await
                            }
                        }
                    };
                    inflight_requests.insert(AssertUnwindSafe(service).catch_unwind());
                }
                Event::AcceptorStopped => {
                    info!(
                        "Draining {} connection(s) and {} job(s)",
                        inflight_requests.len(),
                        jobs.len()
                    );
                    if let Some(drain_tx) = drain_tx.take() {
                        let _ = drain_tx.send(());
                    }
                    deadline = Some(Box::pin(runtime::sleep(shutdown.timeout)));
                }
                Event::RequestProcessed => (),
                Event::BackgroundJobCompleted => (),
                Event::Forced => {
                    if !inflight_requests.is_empty() || !jobs.is_empty() {
                        warn!(
                            "Stopping now: dropping {} connection(s) and {} job(s)",
                            inflight_requests.len(),
                            jobs.len()
                        );
                    }
                    break;
                }
                Event::DeadlinePassed => {
                    warn!(
                        "The shutdown timeout has passed: dropping {} connection(s) and {} job(s)",
                        inflight_requests.len(),
                        jobs.len()
                    );
                    break;
                }
            }
        }
    };

    runtime::block_on(app);
}
