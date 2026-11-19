use std::{
    convert::Infallible,
    future::Future,
    marker::PhantomData,
    net::{SocketAddr, ToSocketAddrs},
    panic::AssertUnwindSafe,
    sync::Arc,
    thread,
};

use futures::{
    future::{pending, poll_fn},
    stream::StreamExt,
};
use futures_concurrency::future::{FutureGroup, Race};
use futures_util::FutureExt;
use hyper::{server::conn::http1, service::service_fn};
use tracing::trace;

use crate::{
    Router,
    job::{
        IntoJob, JobFut, StartupJob, begin_factory, end_factory, one_worker_job, poll_jobs,
        queue_startup_jobs, set_worker_states,
    },
    router::report_missing,
    runtime,
    state::States,
};

const BACKLOG: i32 = 1024;

enum Event<Io> {
    NewConnection { io: Io },
    RequestProcessed,
    BackgroundJobCompleted,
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
            _marker: PhantomData,
        }
    }

    /// Number of worker threads. Defaults to (and is capped at) the number of cores.
    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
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

    /// Runs the server, blocking until the workers exit.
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
        let one_worker = self.startup_jobs;
        let app_factory = async move || {
            let app = factory.build().await;
            // Still in the factory phase of this worker: the jobs are queued, and what they
            // need is checked when the factory returns.
            queue_startup_jobs(&one_worker);
            app
        };

        // Resolved once, here, so a bad address fails before any worker starts.
        let addrs: Vec<SocketAddr> = self
            .socket_addrs
            .to_socket_addrs()
            .expect("should resolve the address passed to `bind`")
            .collect();
        spawn_workers(core_ids, &addrs, &Arc::new(app_factory));
    }
}

fn spawn_workers<R, F>(core_ids: Vec<core_affinity::CoreId>, addrs: &[SocketAddr], factory: &Arc<F>)
where
    R: IntoApp,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    thread::scope(|scope| {
        core_ids.into_iter().for_each(|core_id| {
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

fn build_service<R>(addrs: &[SocketAddr], init: impl Future<Output = R>, reuse_port: bool)
where
    R: IntoApp,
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

        let listener = bind_any(addrs, reuse_port);
        trace!("Starting HTTP server at {:?}", listener.local_addr());

        loop {
            let accept_fut = listener.accept().map(|io| Event::NewConnection { io });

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
                                io,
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

    runtime::block_on(app);
}

/// Binds the first address that works.
fn bind_any(addrs: &[SocketAddr], reuse_port: bool) -> runtime::Listener {
    let mut last_err = None;
    for &addr in addrs {
        match runtime::bind(addr, reuse_port, BACKLOG) {
            Ok(listener) => return listener,
            Err(e) => last_err = Some(e),
        }
    }
    match last_err {
        Some(e) => panic!("cannot listen on {addrs:?}: {e}"),
        None => panic!("the address passed to `bind` resolved to no addresses"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Config(&'static str);

    fn states() -> States {
        States::new().add(Config("monet"))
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
        fn build<M>(factory: impl AppFactory<M>) -> States {
            let app = runtime::block_on(factory.build());
            app.into_app().1
        }

        assert_eq!(build(|| (Router::new(), states())).len(), 1);
        assert_eq!(build(|| (states(), Router::new())).len(), 1);
        assert_eq!(build(async || (states(), Router::new())).len(), 1);
    }
}
