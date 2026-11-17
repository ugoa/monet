use std::{
    any::{Any, TypeId, type_name},
    cell::{Cell, RefCell},
    convert::Infallible,
    future::Future,
    marker::PhantomData,
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::Arc,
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
};

/// A running background job. It runs on the worker thread, and may borrow the worker's state.
type JobFut<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

/// A queued background job. It is `'static`, so that a handler can queue it. The worker loop
/// calls it later with the worker's state, which gives a future that borrows that state.
type Job = Box<dyn for<'a> FnOnce(&'a dyn Any) -> JobFut<'a>>;

thread_local! {
    /// Jobs that `spawn` / `spawn_with` queued, and the worker loop has not taken yet.
    static JOB_QUEUE: RefCell<Vec<Job>> = const { RefCell::new(Vec::new()) };

    /// The waker of the worker loop, so that queueing a job wakes the loop.
    static JOB_WAKER: RefCell<Option<Waker>> = const { RefCell::new(None) };

    /// The state type of the current worker. `spawn_with` checks it in the caller.
    static WORKER_STATE_TYPE: Cell<Option<(TypeId, &'static str)>> = const { Cell::new(None) };
}

const BACKLOG: i32 = 1024;

fn queue_job(job: Job) {
    JOB_QUEUE.with(|queue| queue.borrow_mut().push(job));

    let waker = JOB_WAKER.with(|waker| waker.borrow().clone());
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// Run a background job on the current worker. It does not block the request handlers.
///
/// The job can not use the worker's state. To use the state, call [`spawn_with`].
pub fn spawn<F>(future: F)
where
    F: Future<Output = ()> + 'static, // the job is queued in a thread_local until the loop takes it
{
    queue_job(Box::new(move |_state| Box::pin(future)));
}

/// Run a background job on the current worker, and give it the worker's state as `&S`.
///
/// The job is written like a handler: it borrows the state. It runs later on this same worker,
/// so `Cell` and `RefCell` fields are fine. The job can also capture its own values with
/// `async move`, and it can call `spawn_with` again.
///
/// ```ignore
/// async fn enqueue(app: &AppState) -> &'static str {
///     monet::spawn_with(async |state: &AppState| {
///         state.jobs_done.set(state.jobs_done.get() + 1);
///     });
///     "queued"
/// }
/// ```
///
/// Never hold a `RefCell` borrow across an `.await` in a job. A job that panics is logged and
/// dropped. It does not stop the worker.
///
/// # Panics
///
/// If it is called outside a worker thread, or if `S` is not the state type of this worker
/// (use `()` for stateless apps).
pub fn spawn_with<S, F>(job: F)
where
    S: 'static,
    F: AsyncFnOnce(&S) + 'static,
{
    // Checked here, in the caller, so that a wrong `S` panics in the handler, not in the loop.
    match WORKER_STATE_TYPE.with(Cell::get) {
        None => panic!("`spawn_with` must be called from a monet worker thread"),
        Some((id, name)) if id != TypeId::of::<S>() => {
            panic!(
                "`spawn_with::<{}>`: the state of this worker is `{name}`",
                type_name::<S>()
            )
        }
        Some(_) => {}
    }

    queue_job(Box::new(move |state: &dyn Any| {
        let state: &S = state
            .downcast_ref()
            .expect("the state type was checked by `spawn_with`");
        Box::pin(async move { job(state).await })
    }));
}

/// One step of the job part of the worker loop: take the queued jobs, remember the loop's
/// waker, and poll the running jobs. It is `Ready` when one job has finished, and `Pending` when
/// no job has finished (or no job is running).
fn poll_jobs<'a>(
    cx: &mut Context<'_>,
    state: &'a dyn Any,
    jobs: &mut FutureGroup<JobFut<'a>>,
) -> Poll<()> {
    // Remember the waker first: a job that queues another job while it runs must wake the loop.
    JOB_WAKER.with(|waker| *waker.borrow_mut() = Some(cx.waker().clone()));

    for make in JOB_QUEUE.with(|queue| std::mem::take(&mut *queue.borrow_mut())) {
        let job = make(state);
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

/// What a server factory may return: the worker's router together with its private state,
/// or just a `Router<()>` for stateless applications.
///
/// | factory returns   | meaning                      |
/// |-------------------|------------------------------|
/// | `Router<()>`      | stateless app                |
/// | `(Router<S>, S)`  | app with per-worker state `S` |
#[diagnostic::on_unimplemented(
    message = "a server factory must return `Router<()>` or `(Router<State>, State)`, not `{Self}`",
    note = "if your handlers take `&State`, return `(router, state)`; the router's state type must match"
)]
pub trait IntoApp: 'static {
    type State: 'static;

    fn into_app(self) -> (Router<Self::State>, Self::State);
}

impl IntoApp for Router<()> {
    type State = ();

    fn into_app(self) -> (Router<()>, ()) {
        (self, ())
    }
}

impl<S: 'static> IntoApp for (Router<S>, S) {
    type State = S;

    fn into_app(self) -> (Router<S>, S) {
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

/// Marker: the factory is a plain closure, `|| router` or `|| (router, state)`.
#[doc(hidden)]
pub struct SyncFactory;

/// Marker: the factory is an async closure, `async || { .. }`, for setup that needs `.await`.
#[doc(hidden)]
pub struct AsyncFactory;

/// A server factory: a closure, sync or `async`, that builds one worker's app. Implemented
/// for both forms so that users never name this trait or its marker `M`.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "a server factory must be a closure returning `Router<()>` or `(Router<State>, State)`, not `{Self}`",
    note = "it may be a plain closure (`|| router`) or an async one (`async || (router, state.await)`)",
    note = "if your handlers take `&State`, return `(router, state)`; the router's state type must match"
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

/// Multi-threaded server: one worker per core, each with its own router and state.
///
/// ```ignore
/// // stateless, or state that needs no setup: a plain closure
/// monet::Server::new(|| Router::new().at("/", get(home)))
///     .bind("0.0.0.0:9527")
///     .run();
///
/// // state that needs `.await` to set up: an async closure
/// monet::Server::new(async || {
///     let router = Router::new().at("/", get(home));
///     (router, AppState::connect().await)
/// })
/// .bind("0.0.0.0:9527")
/// .run();
/// ```
///
/// `factory` runs once **on each worker thread, inside that worker's runtime**, and returns
/// the worker's router together with its private state (or only a `Router<()>` when stateless,
/// see [`IntoApp`]). Because it runs on the worker, the state may be `!Send` (`Cell`,
/// `RefCell`, per-core connections, ...); only the factory itself must be `Send + Sync`.
/// State is **per worker**, not global: to share data across workers, capture an `Arc` in the
/// factory and keep it in the state.
pub struct Server<F, A = Unbound, M = SyncFactory> {
    factory: Arc<F>,
    socket_addrs: A,
    workers: usize,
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
            _marker: PhantomData,
        }
    }

    /// Number of worker threads. Defaults to (and is capped at) the number of cores.
    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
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
        let app_factory = async move || factory.build().await;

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
        let (router, state) = init.await.into_app();

        // Owned by the worker for its whole life. Requests and background jobs both borrow it
        // (`&S`). The groups below are declared after it, so they are dropped before it.
        WORKER_STATE_TYPE
            .with(|t| t.set(Some((TypeId::of::<R::State>(), type_name::<R::State>()))));
        let state_any: &dyn Any = &state;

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
                poll_fn(|cx| poll_jobs(cx, state_any, &mut jobs)).await;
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
                                        .dispatch(&state, req.into())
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
        sync::atomic::{AtomicUsize, Ordering::SeqCst},
        task::Wake,
    };

    use super::*;

    struct Counter(Cell<u32>);

    // Each test runs on its own thread, so the thread-locals are not shared between tests.
    fn become_worker<S: 'static>() {
        WORKER_STATE_TYPE.with(|t| t.set(Some((TypeId::of::<S>(), type_name::<S>()))));
    }

    #[test]
    fn job_borrows_the_state_and_can_queue_another_job() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            become_worker::<Counter>();
            let state = Counter(Cell::new(0));
            let who = String::from("alice");

            spawn_with(async move |counter: &Counter| {
                assert_eq!(who, "alice"); // the job owns what it captured
                counter.0.set(counter.0.get() + 1);

                spawn_with(async |counter: &Counter| counter.0.set(counter.0.get() + 10));
            });

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| poll_jobs(cx, &state, &mut jobs)).await;
            }
            assert_eq!(state.0.get(), 11);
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

        become_worker::<Counter>();
        let state = Counter(Cell::new(0));
        let wakes = Arc::new(CountWakes(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wakes));
        let mut jobs = FutureGroup::new();

        // No job yet: pending, and the loop's waker is remembered.
        let polled = poll_jobs(&mut Context::from_waker(&waker), &state, &mut jobs);
        assert!(polled.is_pending());
        assert_eq!(wakes.0.load(SeqCst), 0);

        spawn(async {});
        assert_eq!(wakes.0.load(SeqCst), 1);
    }

    #[test]
    fn a_panicking_job_is_dropped_and_does_not_stop_the_loop() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            become_worker::<Counter>();
            let state = Counter(Cell::new(0));

            spawn_with(async |_: &Counter| panic!("boom, on purpose"));
            spawn_with(async |counter: &Counter| counter.0.set(7));

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| poll_jobs(cx, &state, &mut jobs)).await;
            }
            assert_eq!(state.0.get(), 7);
        });
    }

    #[test]
    #[should_panic(expected = "monet worker thread")]
    fn spawn_with_panics_off_a_worker_thread() {
        spawn_with(async |_: &Counter| {});
    }

    #[test]
    #[should_panic(expected = "the state of this worker is")]
    fn spawn_with_panics_for_a_wrong_state_type() {
        become_worker::<Counter>();
        spawn_with(async |_: &u32| {});
    }
}
