use std::{
    any::{Any, type_name},
    cell::RefCell,
    convert::Infallible,
    future::Future,
    marker::PhantomData,
    ops::Deref,
    panic::AssertUnwindSafe,
    pin::Pin,
    rc::Rc,
    sync::Arc,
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

thread_local! {
    /// The current worker's state, so that `spawn_with` can hand a `'static` handle to jobs.
    static WORKER_STATE: RefCell<Option<Rc<dyn Any>>> = const { RefCell::new(None) };

    static BACKGROUND_JOBS: RefCell<FutureGroup<Pin<Box<dyn Future<Output = ()>>>>> =
        RefCell::new(FutureGroup::new());
}

const BACKLOG: i32 = 1024;

pub fn spawn<F>(future: F)
where
    F: Future<Output = ()> + 'static, // 'static is required because it's stored in thread_local
{
    BACKGROUND_JOBS.with(|group| {
        group.borrow_mut().insert(Box::pin(future));
    });
}

/// An owned, cloneable handle to the worker's state, for background jobs that outlive the
/// request that spawned them. Derefs to `&S`; see [`spawn_with`].
///
/// Request handlers and middlewares don't need this: they simply receive `&S`.
pub struct JobState<S>(Rc<S>);

// Manual impl: deriving would wrongly require `S: Clone`.
impl<S> Clone for JobState<S> {
    fn clone(&self) -> Self {
        JobState(Rc::clone(&self.0))
    }
}

impl<S> Deref for JobState<S> {
    type Target = S;

    fn deref(&self) -> &S {
        &self.0
    }
}

/// Like [`spawn`], but gives the job a [`JobState`] handle to the current worker's state.
///
/// Handlers only borrow the state (`&S`) for the duration of the request, so a background
/// job, which must be `'static`, can't capture it. This hands it an owned handle instead:
///
/// ```ignore
/// async fn enqueue(_app: &AppState, _req: Request) -> &'static str {
///     monet::spawn_with(|app: JobState<AppState>| async move {
///         // runs on this same worker, so `Cell`/`RefCell` fields are fine
///         app.jobs_done.set(app.jobs_done.get() + 1);
///     });
///     "queued"
/// }
/// ```
///
/// # Panics
///
/// If called outside a worker thread, or if `S` is not the state type this worker was started
/// with (use `()` for stateless apps).
pub fn spawn_with<S, F, Fut>(f: F)
where
    S: 'static,
    F: FnOnce(JobState<S>) -> Fut,
    Fut: Future<Output = ()> + 'static,
{
    let state = WORKER_STATE
        .with(|s| s.borrow().clone())
        .expect("`spawn_with` must be called from a monet worker thread");

    let state = state.downcast::<S>().unwrap_or_else(|_| {
        panic!(
            "`spawn_with::<{}>`: this worker's state is of a different type",
            type_name::<S>()
        )
    });

    spawn(f(JobState(state)));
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

        // Owned by the worker for its whole life; requests borrow it (`&S`), and `spawn_with`
        // clones this handle into background jobs.
        let state = Rc::new(state);
        WORKER_STATE.with(|s| *s.borrow_mut() = Some(Rc::clone(&state) as Rc<dyn Any>));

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
                if BACKGROUND_JOBS.with(|g| !g.borrow().is_empty()) {
                    poll_fn(|cx| {
                        BACKGROUND_JOBS.with(|g| Pin::new(&mut *g.borrow_mut()).poll_next(cx))
                    })
                    .await;
                    Event::BackgroundJobCompleted
                } else {
                    pending().await
                }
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
