use std::{
    convert::Infallible, future::Future, marker::PhantomData, panic::AssertUnwindSafe, sync::Arc,
    thread,
};

use compio::net::{TcpListener, TcpSocket, TcpStream, ToSocketAddrsAsync};
use futures::{
    future::{pending, poll_fn},
    stream::StreamExt,
};
use futures_concurrency::future::{FutureGroup, Race};
use futures_util::FutureExt;
use hyper::{server::conn::http1, service::service_fn};
use socket2::{Domain, SockAddr};
use tracing::trace;

use crate::{
    Router,
    job::{
        IntoJob, JobFut, StartupJob, begin_factory, end_factory, one_worker_job, poll_jobs,
        queue_startup_jobs, set_worker_states,
    },
    listener::{HyperStream, Listener, any_addrs},
    logging::try_enable_tracing,
    router::report_missing,
    state::StateSet,
};

const BACKLOG: i32 = 1024;

enum Event {
    NewConnection { io: TcpStream },
    RequestProcessed,
    BackgroundJobCompleted,
}

/// What a server factory may return: the worker's router together with its states, in either
/// order, or just a `Router` for an app without states.
///
/// | factory returns        | meaning                        |
/// |------------------------|--------------------------------|
/// | `Router`               | an app without states          |
/// | `(Router, StateSet)`   | an app with per-worker states  |
/// | `(StateSet, Router)`   | the same, in the other order   |
#[diagnostic::on_unimplemented(
    message = "a server factory must return `Router`, `(Router, StateSet)` or `(StateSet, Router)`, \
               not `{Self}`",
    note = "build the states with `StateSet::new().add(a).add(b)` and return `(router, states)`"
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

impl IntoApp for (StateSet, Router) {
    fn into_app(self) -> (Router, StateSet) {
        let (states, router) = self;
        (router, states)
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
    message = "a server factory must be a closure returning `Router`, `(Router, StateSet)` or \
               `(StateSet, Router)`, not `{Self}`",
    note = "it may be a plain closure (`|| router`) or an async one (`async || (router, states)`)",
    note = "build the states with `StateSet::new().add(a).add(b)`"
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

/// Multi-threaded server: one worker per core, each with its own router and states.
///
/// ```ignore
/// // no states, or states that need no setup: a plain closure
/// monet::Server::new(|| (router, StateSet::new().add(Auth::default()).add(Config::load())))
///     .bind("0.0.0.0:9527")
///     .run();
///
/// // states that need `.await` to set up: an async closure
/// monet::Server::new(async || {
///     let states = StateSet::new().add(Database::connect().await);
///     (router, states)
/// })
/// .bind("0.0.0.0:9527")
/// .run();
/// ```
///
/// `factory` runs once **on each worker thread, inside that worker's runtime**, and returns the
/// worker's router together with its [`StateSet`], in either order (or only a `Router` when there
/// are none; see [`IntoApp`]). Because it runs on the worker, a state may be `!Send` (`Cell`, `RefCell`,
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
    startup_jobs: Vec<StartupJob>,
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
            startup_jobs: Vec::new(),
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
            startup_jobs: self.startup_jobs,
            _marker: PhantomData,
        }
    }

    /// Number of worker threads. Defaults to (and is capped at) the number of cores.
    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }

    /// Start a background job on **one worker** when the server starts: the first worker that is
    /// ready. It runs once for the whole process, with the states of that worker.
    ///
    /// The job is written like the argument of [`spawn`](crate::spawn): a future, or an async
    /// closure that borrows the states that it needs. It starts as soon as the worker's factory
    /// returns, so the states that the factory built are there, and the server checks that they
    /// exist before it serves. It does not delay serving.
    ///
    /// The job only has to be `Send`, because only one worker takes it. To use a value that is not
    /// `Send`, put it in a state: a state may be `!Send`, and the job borrows it. Jobs that start
    /// later, for example in a handler, use [`spawn`](crate::spawn).
    ///
    /// ```ignore
    /// Server::new(|| (router, StateSet::new().add(Db::default())))
    ///     .bind(addr)
    ///     .spawn(async |db: &Db| { /* run the migrations */ })
    ///     .run();
    /// ```
    pub fn spawn<J>(mut self, job: impl IntoJob<J> + Send) -> Self {
        self.startup_jobs.push(one_worker_job(job));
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
        let one_worker = self.startup_jobs;
        let app_factory = async move || {
            let app = factory.build().await;
            // Still in the factory phase of this worker: the jobs are queued, and what they
            // need is checked when the factory returns.
            queue_startup_jobs(&one_worker);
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
        set_worker_states(&states);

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
    use super::*;

    struct Config(&'static str);

    fn states() -> StateSet {
        StateSet::new().add(Config("monet"))
    }

    #[test]
    fn a_router_alone_is_an_app_without_states() {
        let (_, states) = Router::new().into_app();
        assert!(states.is_empty());
    }

    #[test]
    fn router_and_states_are_an_app_in_either_order() {
        let (_, router_first) = (Router::new(), states()).into_app();
        let (_, states_first) = (states(), Router::new()).into_app();

        assert_eq!(router_first.expect::<Config>().0, "monet");
        assert_eq!(states_first.expect::<Config>().0, "monet");
    }

    #[test]
    fn a_factory_may_return_either_order() {
        fn build<M>(factory: impl AppFactory<M>) -> StateSet {
            let app = compio::runtime::Runtime::new()
                .unwrap()
                .block_on(factory.build());
            app.into_app().1
        }

        assert_eq!(build(|| (Router::new(), states())).len(), 1);
        assert_eq!(build(|| (states(), Router::new())).len(), 1);
        assert_eq!(build(async || (states(), Router::new())).len(), 1);
    }
}
