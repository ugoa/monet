use std::{
    cell::RefCell, convert::Infallible, future::Future, panic::AssertUnwindSafe, pin::Pin,
    sync::Arc, thread,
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
    static BACKGROUND_TASKSET: RefCell<FutureGroup<Pin<Box<dyn Future<Output = ()>>>>> =
        RefCell::new(FutureGroup::new());
}

const BACKLOG: i32 = 1024;

pub fn spawn<F>(future: F)
where
    F: Future<Output = ()> + 'static, // 'static is required because it's stored in thread_local
{
    BACKGROUND_TASKSET.with(|group| {
        group.borrow_mut().insert(Box::pin(future));
    });
}

enum Event {
    NewConnection { io: TcpStream },
    RequestProcessed,
    BackgroundTaskCompleted,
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

/// Marker: no state initializer given, see [`Server::with_state`]. Only valid for
/// stateless routers (`Router<()>`).
pub struct NoState;

/// An address the server can listen on; see [`Server::bind`].
#[diagnostic::on_unimplemented(
    message = "this server has no address to listen on, or `{Self}` is not a usable address",
    label = "call `.bind(addr)` before `.run()`"
)]
pub trait ListenAddr: Send + Clone + 'static + ToSocketAddrsAsync {}

impl<A: Send + Clone + 'static + ToSocketAddrsAsync> ListenAddr for A {}

/// Builds a worker's private state. It runs once on each worker thread, inside that
/// worker's runtime.
///
/// Implemented for async closures / `async fn`s returning the state, and for [`NoState`]
/// (which yields `()`).
#[diagnostic::on_unimplemented(
    message = "this server's router needs state `{S}`, but no matching state initializer was given",
    label = "call `.with_state(async || ..)` returning `{S}` before `.run()`",
    note = "stateless routers (`Router<()>`) don't need `.with_state(..)`"
)]
pub trait StateInit<S>: Send + Sync + 'static {
    fn init(&self) -> impl Future<Output = S>;
}

impl StateInit<()> for NoState {
    fn init(&self) -> impl Future<Output = ()> {
        std::future::ready(())
    }
}

impl<S, F> StateInit<S> for F
where
    F: Send + Sync + 'static + AsyncFn() -> S,
{
    fn init(&self) -> impl Future<Output = S> {
        self()
    }
}

/// Multi-threaded server: one worker per core, each with its own router and state.
///
/// ```ignore
/// monet::Server::new(|| Router::new().at("/", get(home)))   // runs on every worker
///     .bind("0.0.0.0:9527")
///     .with_state(async || AppState::connect().await)      // runs on every worker, in its runtime
///     .run();
/// ```
///
/// - The router factory runs once on each worker thread. It must be `Send + Sync`, the
///   `Router` it returns need not be.
/// - The state initializer runs once on each worker thread, **inside that worker's runtime**, so
///   the state may be `!Send` (`Cell`, `RefCell`, per-core connections, ...) and may `.await`
///   during setup. State is **per worker**, not global: to share data across workers, capture an
///   `Arc` in the initializer and keep it in the state.
/// - Stateless apps simply omit [`with_state`](Server::with_state).
pub struct Server<F, A = Unbound, I = NoState> {
    router_factory: Arc<F>,
    socket_addrs: A,
    state_init: Arc<I>,
    workers: usize,
}

impl<S, F> Server<F>
where
    S: 'static,
    F: Send + Sync + 'static + Fn() -> Router<S>,
{
    pub fn new(router_factory: F) -> Self {
        Self {
            router_factory: Arc::new(router_factory),
            socket_addrs: Unbound,
            state_init: Arc::new(NoState),
            workers: 0,
        }
    }
}

impl<S, F, A, I> Server<F, A, I>
where
    S: 'static,
    F: Send + Sync + 'static + Fn() -> Router<S>,
{
    /// The address(es) to listen on.
    pub fn bind<A2>(self, addrs: A2) -> Server<F, A2, I>
    where
        A2: ListenAddr,
    {
        Server {
            router_factory: self.router_factory,
            socket_addrs: addrs,
            state_init: self.state_init,
            workers: self.workers,
        }
    }

    /// How to build each worker's state, which handlers and middlewares receive as `&S`.
    /// `S` must be the state type of the router.
    pub fn with_state<I2>(self, init: I2) -> Server<F, A, I2>
    where
        I2: StateInit<S>,
    {
        Server {
            router_factory: self.router_factory,
            socket_addrs: self.socket_addrs,
            state_init: Arc::new(init),
            workers: self.workers,
        }
    }

    /// Number of worker threads. Defaults to (and is capped at) the number of cores.
    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }
}

impl<S, F, A, I> Server<F, A, I>
where
    S: 'static,
    F: Send + Sync + 'static + Fn() -> Router<S>,
{
    /// Run the server, blocking the current thread until the workers exit.
    pub fn run(self)
    where
        // Method-level (not impl-level) bounds so that rustc reports the custom diagnostics
        // above instead of a generic "method exists but its trait bounds were not satisfied".
        A: ListenAddr,
        I: StateInit<S>,
    {
        try_enable_tracing();

        let mut core_ids = core_affinity::get_core_ids().expect("no reason to fail");
        if self.workers > 0 && self.workers < core_ids.len() {
            core_ids.truncate(self.workers);
        }

        let (router_factory, state_init) = (self.router_factory, self.state_init);
        let app_factory = async move || {
            let state = state_init.init().await;
            (router_factory(), state)
        };

        spawn_workers(core_ids, &self.socket_addrs, &Arc::new(app_factory));
    }
}


pub fn run<R, A, F>(addrs: A, factory: F)
where
    R: IntoApp,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    try_enable_tracing();

    let core_ids = core_affinity::get_core_ids().expect("shall succeed on supported platforms");
    spawn_workers(core_ids, &addrs, &Arc::new(factory));
}

pub fn run_with_single_thread<R, A, F>(addrs: A, factory: F)
where
    R: IntoApp,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
    F: AsyncFnOnce() -> R,
{
    try_enable_tracing();
    build_service(addrs, factory(), false);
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

            let bg_taskset_fut = async {
                if BACKGROUND_TASKSET.with(|g| !g.borrow().is_empty()) {
                    poll_fn(|cx| {
                        BACKGROUND_TASKSET.with(|g| Pin::new(&mut *g.borrow_mut()).poll_next(cx))
                    })
                    .await;
                    Event::BackgroundTaskCompleted
                } else {
                    pending().await
                }
            };

            match (accept_fut, requests_fut, bg_taskset_fut).race().await {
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
                Event::BackgroundTaskCompleted => (),
            }
        }
    };

    let rt = compio::runtime::Runtime::new().expect("shall not fail to create runtime");
    rt.block_on(app);
}
