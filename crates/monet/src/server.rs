use std::{
    any::TypeId,
    cell::{Cell, RefCell},
    convert::Infallible,
    future::Future,
    marker::PhantomData,
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
    thread,
};

use compio::net::{TcpListener, TcpSocket, TcpStream, ToSocketAddrsAsync};
use futures::{
    future::{pending, poll_fn},
    stream::StreamExt,
};
use futures_concurrency::future::{FutureGroup, Race};
use futures_util::{FutureExt, Stream};
use hyper::{server::conn::http1, service::service_fn};
use socket2::{Domain, SockAddr};
use tracing::trace;

use crate::{
    Router,
    listener::{HyperStream, Listener, any_addrs},
    logging::try_enable_tracing,
    router::report_missing,
    state::{StateMetadata, StateSet},
};

/// A running background job. It runs on the worker thread, and may borrow the worker's states.
type JobFut<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

/// A queued background job. It is `'static`, so that a handler can queue it. The worker loop
/// calls it later with the worker's states, which gives a future that borrows them.
type Job = Box<dyn for<'a> FnOnce(&'a StateSet) -> JobFut<'a>>;

thread_local! {
    /// Jobs that `spawn` queued, and the worker loop has not taken yet.
    static JOB_QUEUE: RefCell<Vec<Job>> = const { RefCell::new(Vec::new()) };

    /// The waker of the worker loop, so that queueing a job wakes the loop.
    static JOB_WAKER: RefCell<Option<Waker>> = const { RefCell::new(None) };

    /// The state types of the current worker (`None` off a worker thread). `spawn` checks them in
    /// the caller.
    static WORKER_STATES: RefCell<Option<Vec<(TypeId, &'static str)>>> = const { RefCell::new(None) };

    /// `true` while the server factory of this worker runs. The worker has no states yet, so the
    /// startup jobs of the server can only be queued: the server checks them when the factory
    /// returns. The public `spawn` is not allowed in this phase.
    static IN_FACTORY: Cell<bool> = const { Cell::new(false) };

    /// The states needed by the startup jobs of the server, which are queued while the factory
    /// of the worker runs.
    static STARTUP_NEEDS: RefCell<Vec<StateMetadata>> = const { RefCell::new(Vec::new()) };
}

/// The worker is about to run its factory.
fn begin_factory() {
    IN_FACTORY.with(|flag| flag.set(true));
    STARTUP_NEEDS.with(|needs| needs.borrow_mut().clear());
}

/// The factory returned `states`. Report the jobs that it spawned and that need a state that is
/// not there, as (what needs it, the missing state).
fn end_factory(states: &StateSet) -> Vec<(String, &'static str)> {
    IN_FACTORY.with(|flag| flag.set(false));
    STARTUP_NEEDS
        .with(|needs| std::mem::take(&mut *needs.borrow_mut()))
        .into_iter()
        .filter(|need| !states.contains_id(need.id))
        .map(|need| ("a startup job of the server".to_string(), need.name))
        .collect()
}

const BACKLOG: i32 = 1024;

fn queue_job(job: Job) {
    JOB_QUEUE.with(|queue| queue.borrow_mut().push(job));

    let waker = JOB_WAKER.with(|waker| waker.borrow().clone());
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// A job that is queued, with the states that it needs.
#[doc(hidden)]
pub struct PendingJob {
    run: Job,
    needs: Vec<StateMetadata>,
}

/// Marker: a plain future, `async { .. }`.
#[doc(hidden)]
pub struct FutureJob;
/// Marker: an async closure with no states, `async || { .. }`.
#[doc(hidden)]
pub struct NoStatesJob;
/// Marker: an async closure that borrows the states `T = (A, ..)`, `async |a: &A, ..| { .. }`.
#[doc(hidden)]
pub struct StatesJob<T>(PhantomData<fn() -> T>);

/// Anything that can run as a background job. See [`spawn`].
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a background job",
    label = "not a job",
    note = "a job is a future (`async {{ .. }}`), or an async closure that takes up to 16 states, each as `&T`, in any order: `async |db: &Db, cfg: &Config| {{ .. }}`",
    note = "a state parameter needs its type written out, like `|db: &Db|`"
)]
pub trait IntoJob<M>: 'static {
    fn into_job(self) -> PendingJob;
}

impl<F> IntoJob<FutureJob> for F
where
    F: Future<Output = ()> + 'static,
{
    fn into_job(self) -> PendingJob {
        PendingJob {
            run: Box::new(move |_states| Box::pin(self)),
            needs: Vec::new(),
        }
    }
}

impl<F> IntoJob<NoStatesJob> for F
where
    F: AsyncFnOnce() + 'static,
{
    fn into_job(self) -> PendingJob {
        PendingJob {
            run: Box::new(move |_states| Box::pin(async move { self().await })),
            needs: Vec::new(),
        }
    }
}

/// Writes the job form for an async closure that takes the states `A, ..`.
macro_rules! job_forms {
    ($($a:ident),+) => {
        impl<F, $($a),+> IntoJob<StatesJob<($($a,)+)>> for F
        where
            F: AsyncFnOnce($(&$a),+) + 'static,
            $($a: 'static,)+
        {
            fn into_job(self) -> PendingJob {
                PendingJob {
                    run: Box::new(move |states: &StateSet| {
                        Box::pin(async move { self($(states.expect::<$a>()),+).await })
                    }),
                    needs: vec![$(StateMetadata::of::<$a>()),+],
                }
            }
        }
    };
}

job_forms!(S1);
job_forms!(S1, S2);
job_forms!(S1, S2, S3);
job_forms!(S1, S2, S3, S4);
job_forms!(S1, S2, S3, S4, S5);
job_forms!(S1, S2, S3, S4, S5, S6);
job_forms!(S1, S2, S3, S4, S5, S6, S7);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14);
job_forms!(
    S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15
);
job_forms!(
    S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16
);

/// Run a background job on the current worker. It does not block the request handlers.
///
/// A job is written like a handler. It can be a plain future, or an async closure that borrows
/// the states that it needs, up to 16, each as `&T`, in any order. Other states are not
/// touched.
///
/// ```ignore
/// monet::spawn(async { /* needs no state */ });
///
/// monet::spawn(async |stats: &JobStats| {
///     stats.done.set(stats.done.get() + 1);
/// });
///
/// monet::spawn(async |db: &Db, cfg: &Config| {
///     db.save(&cfg.table).await;
/// });
/// ```
///
/// The job runs later on this same worker, so `Cell` and `RefCell` states are fine. It can capture
/// its own values with `async move`, and it can call `spawn` again. It can use any state of the
/// worker, from any code that runs on the worker. Write the type of each state parameter, as in
/// `|db: &Db|`.
///
/// Never hold a `RefCell` borrow across an `.await` in a job. A job that panics is logged and
/// dropped. It does not stop the worker.
///
/// # Startup jobs
///
/// Do not call this function in the server factory. To start a job when the server starts, declare
/// it on the server with [`Server::spawn_local`] (on every worker) or [`Server::spawn`] (on one
/// worker). They start the job when the worker's factory has returned, and they check what the
/// job needs before the server serves.
///
/// # Panics
///
/// In the server factory, always.
///
/// A job that needs states panics here, in the caller, if it is not called on a worker thread, or
/// if the worker has no state of one of the types. The message lists all missing types. A plain
/// future needs no state and can be spawned anywhere else.
pub fn spawn<M>(job: impl IntoJob<M>) {
    if IN_FACTORY.with(Cell::get) {
        panic!(
            "`monet::spawn` can't be called in the server factory: declare a job that starts \
             with the server with `Server::spawn_local` (on every worker) or `Server::spawn` \
             (on one worker)"
        );
    }
    spawn_pending(job.into_job());
}

/// Queue a job that was already converted. The part of [`spawn`] that does the work.
fn spawn_pending(job: PendingJob) {
    let PendingJob { run, needs } = job;

    // Checked here, in the caller, so that a missing state panics in the handler, not in the loop.
    if !needs.is_empty() {
        let checked = WORKER_STATES.with(|worker| match worker.borrow().as_ref() {
            None => false,
            Some(provided) => {
                let missing: Vec<&str> = needs
                    .iter()
                    .filter(|need| !provided.iter().any(|(id, _)| *id == need.id))
                    .map(|need| need.name)
                    .collect();
                if !missing.is_empty() {
                    let mut have: Vec<_> = provided.iter().map(|(_, name)| *name).collect();
                    have.sort_unstable();
                    panic!(
                        "`spawn`: this worker has no state of type {}; it has: {}",
                        missing.join(", "),
                        have.join(", ")
                    )
                }
                true
            }
        });

        if !checked {
            if IN_FACTORY.with(Cell::get) {
                // The worker's states do not exist yet. The job is queued, and the server checks
                // what it needs when the factory returns, before it serves.
                STARTUP_NEEDS.with(|startup| startup.borrow_mut().extend(needs));
            } else {
                panic!("`spawn` with states must be called on a monet worker thread");
            }
        }
    }

    queue_job(run);
}

/// One step of the job part of the worker loop: take the queued jobs, remember the loop's
/// waker, and poll the running jobs. It is `Ready` when one job has finished, and `Pending` when
/// no job has finished (or no job is running).
fn poll_jobs<'a>(
    cx: &mut Context<'_>,
    states: &'a StateSet,
    jobs: &mut FutureGroup<JobFut<'a>>,
) -> Poll<()> {
    // Remember the waker first: a job that queues another job while it runs must wake the loop.
    JOB_WAKER.with(|waker| *waker.borrow_mut() = Some(cx.waker().clone()));

    for make in JOB_QUEUE.with(|queue| std::mem::take(&mut *queue.borrow_mut())) {
        let job = make(states);
        jobs.insert(Box::pin(async move {
            // A panic in a job must not take down the worker, like a panic in a request.
            if AssertUnwindSafe(job).catch_unwind().await.is_err() {
                tracing::error!("a background job panicked");
            }
        }));
    }

    if jobs.is_empty() {
        return Poll::Pending;
    }
    match Pin::new(jobs).poll_next(cx) {
        Poll::Ready(Some(())) => Poll::Ready(()),
        _ => Poll::Pending,
    }
}

enum Event {
    NewConnection { io: TcpStream },
    RequestProcessed,
    BackgroundJobCompleted,
}

/// What a server factory may return: the worker's router together with its states, or just a
/// `Router` for an app without states.
///
/// | factory returns       | meaning                            |
/// |-----------------------|------------------------------------|
/// | `Router`              | an app without states              |
/// | `(Router, StateSet)`     | an app with per-worker states      |
#[diagnostic::on_unimplemented(
    message = "a server factory must return `Router` or `(Router, StateSet)`, not `{Self}`",
    note = "build the states with `StateSet::new().with(a).with(b)` and return `(router, states)`"
)]
pub trait IntoApp: 'static {
    fn into_app(self) -> (Router, StateSet);
}

impl IntoApp for Router {
    fn into_app(self) -> (Router, StateSet) {
        (self, StateSet::new())
    }
}

impl IntoApp for (Router, StateSet) {
    fn into_app(self) -> (Router, StateSet) {
        self
    }
}

/// Marker: no address bound yet, see [`Server::bind`]. A server in this state can't `run`.
pub struct Unbound;

/// An address the server can listen on; see [`Server::bind`].
#[diagnostic::on_unimplemented(
    message = "this server has no address to listen on, or `{Self}` is not a usable address",
    label = "call `.bind(addr)` before `.run()`"
)]
pub trait ListenAddr: Send + Clone + 'static + ToSocketAddrsAsync {}

impl<A: Send + Clone + 'static + ToSocketAddrsAsync> ListenAddr for A {}

/// Marker: the factory is a plain closure, `|| router` or `|| (router, states)`.
#[doc(hidden)]
pub struct SyncFactory;

/// Marker: the factory is an async closure, `async || { .. }`, for setup that needs `.await`.
#[doc(hidden)]
pub struct AsyncFactory;

/// A server factory: a closure, sync or `async`, that builds one worker's app. Implemented
/// for both forms so that users never name this trait or its marker `M`.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "a server factory must be a closure returning `Router` or `(Router, StateSet)`, not `{Self}`",
    note = "it may be a plain closure (`|| router`) or an async one (`async || (router, states)`)",
    note = "build the states with `StateSet::new().with(a).with(b)`"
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

/// A job that every worker starts at startup: it makes a new copy of the job for each worker.
type EachWorkerJob = Arc<dyn Fn() -> PendingJob + Send + Sync>;

/// A job that only one worker starts at startup: the first worker that takes it.
type OneWorkerJob = Arc<Mutex<Option<Box<dyn FnOnce() -> PendingJob + Send>>>>;

fn each_worker_job<M>(job: impl IntoJob<M> + Clone + Send + Sync) -> EachWorkerJob {
    Arc::new(move || job.clone().into_job())
}

fn one_worker_job<M>(job: impl IntoJob<M> + Send) -> OneWorkerJob {
    Arc::new(Mutex::new(Some(Box::new(move || job.into_job()))))
}

/// Queue the startup jobs of the server on this worker. It runs while the worker's factory runs,
/// before the states exist, so what the jobs need is checked when the factory returns.
fn queue_startup_jobs(each_worker: &[EachWorkerJob], one_worker: &[OneWorkerJob]) {
    for make in each_worker {
        spawn_pending(make());
    }
    for slot in one_worker {
        let make = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(make) = make {
            spawn_pending(make());
        }
    }
}

/// Multi-threaded server: one worker per core, each with its own router and states.
///
/// ```ignore
/// // no states, or states that need no setup: a plain closure
/// monet::Server::new(|| (router, StateSet::new().with(Auth::default()).with(Config::load())))
///     .bind("0.0.0.0:9527")
///     .run();
///
/// // states that need `.await` to set up: an async closure
/// monet::Server::new(async || {
///     let states = StateSet::new().with(Database::connect().await);
///     (router, states)
/// })
/// .bind("0.0.0.0:9527")
/// .run();
/// ```
///
/// `factory` runs once **on each worker thread, inside that worker's runtime**, and returns the
/// worker's router together with its [`StateSet`] (or only a `Router` when there are none; see
/// [`IntoApp`]). Because it runs on the worker, a state may be `!Send` (`Cell`, `RefCell`,
/// per-core connections, ...); only the factory itself must be `Send + Sync`.
///
/// Before a worker serves, the server checks that its states include everything that its
/// handlers and middlewares ask for, and it panics with a list of what is missing if not.
///
/// States are **per worker**, not global: to share data across workers, capture an `Arc` in the
/// factory and put a clone of it in the states.
pub struct Server<F, A = Unbound, M = SyncFactory> {
    factory: Arc<F>,
    socket_addrs: A,
    workers: usize,
    each_worker: Vec<EachWorkerJob>,
    one_worker: Vec<OneWorkerJob>,
    _marker: PhantomData<fn() -> M>,
}

impl<F, M> Server<F, Unbound, M>
where
    F: AppFactory<M>,
{
    pub fn new(factory: F) -> Self {
        Self {
            factory: Arc::new(factory),
            socket_addrs: Unbound,
            workers: 0,
            each_worker: Vec::new(),
            one_worker: Vec::new(),
            _marker: PhantomData,
        }
    }
}

impl<F, A, M> Server<F, A, M>
where
    F: AppFactory<M>,
{
    /// The address(es) to listen on.
    pub fn bind<A2>(self, addrs: A2) -> Server<F, A2, M>
    where
        A2: ListenAddr,
    {
        Server {
            factory: self.factory,
            socket_addrs: addrs,
            workers: self.workers,
            each_worker: self.each_worker,
            one_worker: self.one_worker,
            _marker: PhantomData,
        }
    }

    /// Number of worker threads. Defaults to (and is capped at) the number of cores.
    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }

    /// Start a background job on **every worker** when the server starts. The name says that each
    /// worker runs its own, local copy of the job. To run a job on one worker only, use
    /// [`Server::spawn`].
    ///
    /// The job is written like the argument of [`spawn`]: a future, or an async closure that
    /// borrows the states that it needs. It starts as soon as the worker's factory returns, so
    /// the states that the factory built are there, and the server checks that they exist before
    /// it serves. It does not delay serving. Each worker runs its own copy, with its own states,
    /// which suits a per-worker cache or connection.
    ///
    /// ```ignore
    /// Server::new(|| (router, StateSet::new().with(Db::default()).with(Cache::default())))
    ///     .bind(addr)
    ///     .spawn_local(async |db: &Db, cache: &Cache| { /* refresh the cache of this worker */ })
    ///     .run();
    /// ```
    ///
    /// The server hands a copy of the job to each worker thread, so the job must be
    /// `Clone + Send + Sync`: it may capture an `Arc`, but not an `Rc`. To use a value that is not
    /// `Send` or not `Clone`, put it in a state: a state may be `!Send`, and the job borrows it.
    /// Jobs that start later, for example in a handler, use [`spawn`].
    pub fn spawn_local<J>(mut self, job: impl IntoJob<J> + Clone + Send + Sync) -> Self {
        self.each_worker.push(each_worker_job(job));
        self
    }

    /// Start a background job on **one worker** when the server starts: the first worker that is
    /// ready. It runs once for the whole process, with the states of that worker.
    ///
    /// Everything else is as for [`Server::spawn_local`]. The job only has to be `Send`, because only
    /// one worker takes it.
    ///
    /// ```ignore
    /// Server::new(|| (router, StateSet::new().with(Db::default())))
    ///     .bind(addr)
    ///     .spawn(async |db: &Db| { /* run the migrations */ })
    ///     .run();
    /// ```
    pub fn spawn<J>(mut self, job: impl IntoJob<J> + Send) -> Self {
        self.one_worker.push(one_worker_job(job));
        self
    }

    /// Run the server, blocking the current thread until the workers exit.
    pub fn run(self)
    where
        // A method-level (not impl-level) bound so that rustc reports the custom diagnostic
        // above instead of "method exists but its trait bounds were not satisfied".
        A: ListenAddr,
    {
        try_enable_tracing();

        let mut core_ids = core_affinity::get_core_ids().expect("no reason to fail");
        if self.workers > 0 && self.workers < core_ids.len() {
            core_ids.truncate(self.workers);
        }

        let factory = self.factory;
        let (each_worker, one_worker) = (self.each_worker, self.one_worker);
        let app_factory = async move || {
            let app = factory.build().await;
            // Still in the factory phase of this worker: the jobs are queued, and what they
            // need is checked when the factory returns.
            queue_startup_jobs(&each_worker, &one_worker);
            app
        };

        spawn_workers(core_ids, &self.socket_addrs, &Arc::new(app_factory));
    }
}

fn spawn_workers<R, A, F>(core_ids: Vec<core_affinity::CoreId>, addrs: &A, factory: &Arc<F>)
where
    R: IntoApp,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    thread::scope(|scope| {
        core_ids.into_iter().for_each(|core_id| {
            let addrs = addrs.clone();
            let factory = Arc::clone(factory);

            scope.spawn(move || {
                trace!("Starting Worker thread {:?} ", core_id.id);

                // Not supported on macOS. https://developer.apple.com/forums/thread/44002
                core_affinity::set_for_current(core_id);

                // The future is created on the worker thread, so it (and `S`) needn't be Send.
                build_service(addrs, async move { factory().await }, true);
            });
        });
    });
}

fn build_service<R, A>(addrs: A, init: impl Future<Output = R>, reuse_port: bool)
where
    R: IntoApp,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
{
    let app = async {
        // Runs inside the worker's runtime so per-core resources can be created here.
        begin_factory();
        let (router, states) = init.await.into_app();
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
        WORKER_STATES.with(|worker| *worker.borrow_mut() = Some(states.provided()));

        let mut jobs: FutureGroup<JobFut<'_>> = FutureGroup::new();
        let mut inflight_requests = FutureGroup::new();

        let socket: TcpSocket = any_addrs(addrs, |addr| async move {
            let sa = SockAddr::from(addr);
            let socket: TcpSocket = match sa.domain() {
                Domain::IPV4 => TcpSocket::new_v4().await,
                Domain::IPV6 => TcpSocket::new_v6().await,
                _ => panic!("Unsupported Domain"),
            }
            .expect("should create TcpSocket successfully");
            socket.set_reuseport(reuse_port).expect("should not fail");
            socket.bind(addr).await.expect("should not fail");
            Ok(socket)
        })
        .await
        .unwrap();

        trace!(
            "Starting HTTP server at {:?}",
            &socket
                .local_addr()
                .expect("should be resolved as valid address")
        );

        let mut listener: TcpListener = socket.listen(BACKLOG).await.unwrap();

        loop {
            let accept_fut = <TcpListener as Listener>::accept(&mut listener)
                .map(|(io, _)| Event::NewConnection { io });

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

            match (accept_fut, requests_fut, bg_jobs_fut).race().await {
                Event::NewConnection { io } => {
                    let service = async {
                        http1::Builder::new()
                            .keep_alive(true)
                            .serve_connection(
                                HyperStream::new_plain(io),
                                service_fn(async |req| {
                                    router
                                        .dispatch(&states, req.into())
                                        .map(Ok::<_, Infallible>)
                                        .await
                                }),
                            )
                            .with_upgrades()
                            .await
                    };
                    inflight_requests.insert(AssertUnwindSafe(service).catch_unwind());
                }
                Event::RequestProcessed => (),
                Event::BackgroundJobCompleted => (),
            }
        }
    };

    let rt = compio::runtime::Runtime::new().expect("shall not fail to create runtime");
    rt.block_on(app);
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::atomic::{AtomicUsize, Ordering::SeqCst},
        task::Wake,
    };

    use super::*;

    struct Counter(Cell<u32>);
    struct Label(&'static str);

    // Each test runs on its own thread, so the thread-locals are not shared between tests.
    fn become_worker(states: &StateSet) {
        WORKER_STATES.with(|worker| *worker.borrow_mut() = Some(states.provided()));
    }

    #[test]
    fn job_borrows_the_state_and_can_queue_another_job() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let states = StateSet::new().with(Counter(Cell::new(0)));
            become_worker(&states);
            let who = String::from("alice");

            spawn(async move |counter: &Counter| {
                assert_eq!(who, "alice"); // the job owns what it captured
                counter.0.set(counter.0.get() + 1);

                spawn(async |counter: &Counter| counter.0.set(counter.0.get() + 10));
            });

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 11);
        });
    }

    #[test]
    fn a_job_can_use_any_of_the_states() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let states = StateSet::new()
                .with(Counter(Cell::new(0)))
                .with(Label("monet"));
            become_worker(&states);

            // Two jobs, each for a different state of the same worker.
            spawn(async |label: &Label| assert_eq!(label.0, "monet"));
            spawn(async |counter: &Counter| counter.0.set(5));

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 5);
        });
    }

    #[test]
    fn queueing_a_job_wakes_the_loop() {
        struct CountWakes(AtomicUsize);
        impl Wake for CountWakes {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, SeqCst);
            }
        }

        let states = StateSet::new().with(Counter(Cell::new(0)));
        become_worker(&states);
        let wakes = Arc::new(CountWakes(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wakes));
        let mut jobs = FutureGroup::new();

        // No job yet: pending, and the loop's waker is remembered.
        let polled = poll_jobs(&mut Context::from_waker(&waker), &states, &mut jobs);
        assert!(polled.is_pending());
        assert_eq!(wakes.0.load(SeqCst), 0);

        spawn(async {});
        assert_eq!(wakes.0.load(SeqCst), 1);
    }

    #[test]
    fn a_panicking_job_is_dropped_and_does_not_stop_the_loop() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let states = StateSet::new().with(Counter(Cell::new(0)));
            become_worker(&states);

            spawn(async |_: &Counter| panic!("boom, on purpose"));
            spawn(async |counter: &Counter| counter.0.set(7));

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 7);
        });
    }

    #[test]
    #[should_panic(expected = "monet worker thread")]
    fn a_job_with_states_panics_off_a_worker_thread() {
        spawn(async |_: &Counter| {});
    }

    #[test]
    fn a_plain_future_can_be_spawned_anywhere() {
        // No worker, and no state needed: this only queues the job.
        spawn(async {});
        spawn(async || {});
    }

    #[test]
    #[should_panic(expected = "has no state of type")]
    fn a_job_panics_for_a_missing_state() {
        become_worker(&StateSet::new().with(Counter(Cell::new(0))));
        spawn(async |_: &Label| {});
    }

    #[test]
    fn the_panic_for_missing_states_lists_all_of_them() {
        struct First;
        struct Second;
        become_worker(&StateSet::new().with(Counter(Cell::new(0))));

        let panic = std::panic::catch_unwind(|| {
            spawn(async |_: &Counter, _: &First, _: &Second| {});
        })
        .unwrap_err();
        let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();

        assert!(
            message.contains("First") && message.contains("Second"),
            "{message}"
        );
        assert!(
            message.contains("it has:") && message.contains("Counter"),
            "{message}"
        );
    }

    #[test]
    #[should_panic(expected = "can't be called in the server factory")]
    fn spawn_is_not_allowed_in_the_server_factory() {
        begin_factory();
        spawn(async {}); // even a plain future
    }

    #[test]
    #[should_panic(expected = "`Server::spawn_local`")]
    fn the_message_points_to_the_server_methods() {
        begin_factory();
        spawn(async |_: &Counter| {}); // a job with states
    }

    #[test]
    fn spawn_is_allowed_again_when_the_factory_returns() {
        begin_factory();
        end_factory(&StateSet::new());
        spawn(async {}); // no panic: the factory phase is over
    }

    #[test]
    #[should_panic(expected = "monet worker thread")]
    fn the_factory_phase_ends_when_the_factory_returns() {
        begin_factory();
        end_factory(&StateSet::new());
        // Not in the factory any more, and not a worker with states: this is an error again.
        spawn(async |_: &Counter| {});
    }

    #[test]
    fn server_jobs_run_on_every_worker_and_once_jobs_on_one_worker() {
        let each_runs = Arc::new(AtomicUsize::new(0));
        let once_runs = Arc::new(AtomicUsize::new(0));

        // Registered once, like `Server::spawn_local` and `Server::spawn` do.
        let each_worker = vec![each_worker_job({
            let runs = Arc::clone(&each_runs);
            async move |_: &Counter| {
                runs.fetch_add(1, SeqCst);
            }
        })];
        let one_worker = vec![one_worker_job({
            let runs = Arc::clone(&once_runs);
            async move |_: &Counter| {
                runs.fetch_add(1, SeqCst);
            }
        })];

        compio::runtime::Runtime::new().unwrap().block_on(async {
            // Three "workers", one after the other, on this thread. Each runs its factory phase.
            for worker in 0..3 {
                begin_factory();
                queue_startup_jobs(&each_worker, &one_worker);
                let states = StateSet::new().with(Counter(Cell::new(0)));
                assert!(end_factory(&states).is_empty());
                become_worker(&states);

                // The first worker has two jobs to run. The other workers have one.
                let mut jobs = FutureGroup::new();
                for _ in 0..(if worker == 0 { 2 } else { 1 }) {
                    poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
                }
            }
        });

        assert_eq!(each_runs.load(SeqCst), 3); // once for each worker
        assert_eq!(once_runs.load(SeqCst), 1); // once for the whole process
    }

    #[test]
    fn a_server_job_with_a_missing_state_is_reported_when_the_factory_returns() {
        begin_factory();
        queue_startup_jobs(
            &[each_worker_job(async |_: &Counter, _: &Label| {})],
            &[one_worker_job(async |_: &Counter, _: &Third| {})],
        );
        let problems = end_factory(&StateSet::new().with(Counter(Cell::new(0))));

        assert_eq!(problems.len(), 2);
        assert!(problems.iter().any(|(_, state)| state.contains("Label")));
        assert!(problems.iter().any(|(_, state)| state.contains("Third")));
    }

    struct Third(Cell<u32>);
    struct Fourth(Cell<u32>);

    #[test]
    fn jobs_take_none_to_four_states_and_overlap_on_the_same_state() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let states = StateSet::new()
                .with(Counter(Cell::new(0)))
                .with(Label("monet"))
                .with(Third(Cell::new(0)))
                .with(Fourth(Cell::new(0)));
            become_worker(&states);

            spawn(async {}); // a plain future
            spawn(async || {}); // a closure without states
            spawn(async |c: &Counter| c.0.set(c.0.get() + 1)); // one state
            // Two jobs that both wait while they hold `Label`, so they overlap on it.
            spawn(async |c: &Counter, l: &Label| {
                compio::runtime::time::sleep(std::time::Duration::from_millis(2)).await;
                c.0.set(c.0.get() + l.0.len() as u32);
            });
            spawn(async |l: &Label, t: &Third| {
                compio::runtime::time::sleep(std::time::Duration::from_millis(2)).await;
                t.0.set(l.0.len() as u32);
            });
            // Three and four states. Each job writes to its own place, so the order does not matter.
            spawn(async |l: &Label, t: &Third, f: &Fourth| {
                let _ = t; // taken, but not used
                f.0.set(l.0.len() as u32 + 7);
            });
            spawn(async |c: &Counter, l: &Label, t: &Third, f: &Fourth| {
                let _ = (l, t, f); // taken, but not used
                c.0.set(c.0.get() + 100);
            });

            let mut jobs = FutureGroup::new();
            for _ in 0..7 {
                // one wait for each of the 7 jobs
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
            }

            // 1 (one state) + 5 (two states) + 100 (four states), in any order.
            assert_eq!(states.expect::<Counter>().0.get(), 106);
            assert_eq!(states.expect::<Third>().0.get(), 5);
            assert_eq!(states.expect::<Fourth>().0.get(), 12);
        });
    }

    macro_rules! sixteen {
        ($($name:ident),+) => { $(struct $name(Cell<u32>);)+ };
    }
    sixteen!(
        S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16
    );

    #[test]
    fn a_job_can_take_sixteen_states_in_any_order() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let states = StateSet::new()
                .with(S1(Cell::new(0)))
                .with(S2(Cell::new(0)))
                .with(S3(Cell::new(0)))
                .with(S4(Cell::new(0)))
                .with(S5(Cell::new(0)))
                .with(S6(Cell::new(0)))
                .with(S7(Cell::new(0)))
                .with(S8(Cell::new(0)))
                .with(S9(Cell::new(0)))
                .with(S10(Cell::new(0)))
                .with(S11(Cell::new(0)))
                .with(S12(Cell::new(0)))
                .with(S13(Cell::new(0)))
                .with(S14(Cell::new(0)))
                .with(S15(Cell::new(0)))
                .with(S16(Cell::new(0)));
            become_worker(&states);

            // The states are listed from the last to the first.
            spawn(
                async |s16: &S16,
                       s15: &S15,
                       s14: &S14,
                       s13: &S13,
                       s12: &S12,
                       s11: &S11,
                       s10: &S10,
                       s9: &S9,
                       s8: &S8,
                       s7: &S7,
                       s6: &S6,
                       s5: &S5,
                       s4: &S4,
                       s3: &S3,
                       s2: &S2,
                       s1: &S1| {
                    s1.0.set(1);
                    s16.0.set(16);
                    let _ = (s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12, s13, s14, s15);
                },
            );

            let mut jobs = FutureGroup::new();
            poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;

            assert_eq!(states.expect::<S1>().0.get(), 1);
            assert_eq!(states.expect::<S16>().0.get(), 16);
        });
    }
}
