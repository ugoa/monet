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
    job::{JobFut, Worker},
    on_ready::{self, Ready, ReadyJob, ReadyJobs},
    router::report_missing,
    runtime,
    shutdown::{Control, ShutdownHandle},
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
/// SIGINT and SIGTERM stop the server gracefully, and a second signal stops it now.
pub struct Server<F, A = Unbound, M = SyncFactory, B = ()> {
    factory: Arc<F>,
    socket_addrs: A,
    workers: usize,
    control: Arc<Control>,
    signals: bool,
    shutdown_signal: Option<ShutdownSignal>,
    shutdown_timeout: Duration,
    on_ready: B,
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
            control: Control::new(),
            signals: true,
            shutdown_signal: None,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            on_ready: (),
            _marker: PhantomData,
        }
    }
}

impl<F, A, M, B> Server<F, A, M, B>
where
    F: AppFactory<M>,
    B: ReadyJobs,
{
    /// Sets the address to listen on. It is resolved when the server runs.
    pub fn bind<A2>(self, addrs: A2) -> Server<F, A2, M, B>
    where
        A2: ListenAddr,
    {
        Server {
            factory: self.factory,
            socket_addrs: addrs,
            workers: self.workers,
            control: self.control,
            signals: self.signals,
            shutdown_signal: self.shutdown_signal,
            shutdown_timeout: self.shutdown_timeout,
            on_ready: self.on_ready,
            _marker: PhantomData,
        }
    }

    /// Number of worker threads. Defaults to (and is capped at) the number of cores.
    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }

    /// How long a graceful stop may take before the rest is dropped. Defaults to 30 seconds.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// Leaves SIGINT and SIGTERM to the app.
    pub fn disable_signals(mut self) -> Self {
        self.signals = false;
        self
    }

    /// Stops the server gracefully when `signal` resolves, instead of on SIGINT and SIGTERM. The
    /// future runs on a thread and runtime of its own.
    ///
    /// ```ignore
    /// use monet::rt::signal::unix::{SignalKind, signal};
    ///
    /// // tokio's signals must be created inside the future, where its runtime runs.
    /// let hangup = async { signal(SignalKind::hangup()).unwrap().recv().await; };
    /// Server::new(factory).bind(addr).shutdown_signal(hangup).run();
    /// ```
    pub fn shutdown_signal(mut self, signal: impl Future<Output = ()> + Send + 'static) -> Self {
        self.signals = false;
        self.shutdown_signal = Some(Box::pin(signal));
        self
    }

    /// Runs a job alongside the server, on the thread that calls [`run`](Self::run), from when
    /// every worker has started. The job needn't be `Send` or `'static`, so it can borrow from the
    /// caller, and a graceful shutdown waits for it until the timeout.
    ///
    /// A job is a future, an async closure without arguments, or one that takes the server's
    /// [`ShutdownHandle`]:
    ///
    /// ```ignore
    /// let stats = Rc::new(Stats::default());
    /// Server::new(factory)
    ///     .bind(addr)
    ///     .on_ready(async { announce().await })
    ///     .on_ready(async move |shutdown: &ShutdownHandle| report(&stats, shutdown).await)
    ///     .run();
    /// ```
    pub fn on_ready<J, K>(self, job: J) -> Server<F, A, M, (B, Ready<J, K>)>
    where
        // A method-level bound, so that rustc reports the custom diagnostic of `ReadyJob`.
        J: ReadyJob<K>,
    {
        Server {
            factory: self.factory,
            socket_addrs: self.socket_addrs,
            workers: self.workers,
            control: self.control,
            signals: self.signals,
            shutdown_signal: self.shutdown_signal,
            shutdown_timeout: self.shutdown_timeout,
            on_ready: (self.on_ready, Ready(job, PhantomData)),
            _marker: PhantomData,
        }
    }

    /// A handle to shut this server down.
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        ShutdownHandle(Arc::clone(&self.control))
    }

    /// Runs the server, blocking until it has stopped.
    ///
    /// The calling thread accepts the connections and hands them to the workers, round-robin. With
    /// `on_ready` jobs, it runs them instead, and a thread of its own accepts.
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
        let app_factory = async move || factory.build().await;

        // Resolved once, here, so a bad address fails before any worker starts.
        let addrs: Vec<SocketAddr> = self
            .socket_addrs
            .to_socket_addrs()
            .expect("should resolve the address passed to `bind`")
            .collect();
        let listener = acceptor::bind_any(&addrs);
        trace!("Listening on {:?}", listener.local_addr());

        if let Some(signal) = self.shutdown_signal {
            let shutdown = ShutdownHandle(Arc::clone(&self.control));
            thread::spawn(move || {
                let stopped = shutdown.started();
                if runtime::block_on((signal.map(|_| true), stopped.map(|_| false)).race()) {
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
            listener,
            &Arc::new(app_factory),
            self.on_ready,
            &shutdown,
        );
        // Also when no worker was left, to end the `shutdown_signal` thread.
        shutdown.control.draining.fire();
    }
}

struct Shutdown {
    control: Arc<Control>,
    signals: bool,
    timeout: Duration,
}

fn spawn_workers<R, F, B>(
    core_ids: Vec<core_affinity::CoreId>,
    listener: TcpListener,
    factory: &Arc<F>,
    on_ready: B,
    shutdown: &Shutdown,
) where
    B: ReadyJobs,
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

        // Start to accept and dispatch connections.
        let accept = move || acceptor.run(listener, ready_rx, &shutdown.control, shutdown.signals);
        if on_ready.is_empty() {
            return accept();
        }
        let acceptor = scope.spawn(accept);
        on_ready::run(on_ready, &shutdown.control, shutdown.timeout);
        acceptor
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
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
        let (router, mut states) = init.await.into_app();
        if !states.contains::<ShutdownHandle>() {
            states = states.add(ShutdownHandle(Arc::clone(&shutdown.control)));
        }
        let (worker, queue) = Worker::new();
        let states = states.add(worker);

        // Fail before serving, with a list of everything that the handlers and middlewares need
        // but the states lack.
        let problems = router.missing(&states);
        if !problems.is_empty() {
            panic!("{}", report_missing(problems, &states));
        }

        // Owned by the worker for its whole life. Requests and background jobs both borrow them.
        // The groups below are declared after them, so they are dropped before them.
        queue.set_states(&states);

        let mut jobs: FutureGroup<JobFut<'_>> = FutureGroup::new();
        let mut inflight_requests = FutureGroup::new();

        let (drain_tx, drain_rx) = oneshot::channel::<()>();
        let mut drain_tx = Some(drain_tx);
        let drain = drain_rx.shared();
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
            if draining && inflight_requests.is_empty() && jobs.is_empty() && queue.is_empty() {
                break;
            }

            let accept_fut = async {
                // A closed inbox would yield `None` again at once.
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
                poll_fn(|cx| queue.poll(cx, &states, &mut jobs)).await;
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
