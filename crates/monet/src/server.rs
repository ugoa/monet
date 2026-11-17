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

/// Multi-threaded (one worker per core) server.
///
/// `factory` runs once **on each worker thread, inside that worker's runtime**, and returns
/// the worker's private state together with its router. Because it runs on the worker, the
/// state may be `!Send` (`Cell`, `RefCell`, per-core connections, ...); only the factory
/// itself must be `Send + Sync`. State is **per worker**, not global: share data across
/// workers by capturing an `Arc` in the factory and storing it in the state.
pub struct Server<F, A> {
    factory: Arc<F>,
    socket_addrs: A,
    workers: usize,
}

impl<S, F, A> Server<F, A>
where
    S: 'static,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
    F: Send + Sync + 'static + AsyncFn() -> (S, Router<S>),
{
    pub fn new(addrs: A, factory: F) -> Self {
        Self {
            factory: Arc::new(factory),
            socket_addrs: addrs,
            workers: 0,
        }
    }

    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }

    pub fn run(&mut self) {
        try_enable_tracing();

        let mut core_ids = core_affinity::get_core_ids().expect("no reason to fail");
        if self.workers > 0 && self.workers < core_ids.len() {
            core_ids.truncate(self.workers);
        }

        spawn_workers(core_ids, &self.socket_addrs, &self.factory);
    }
}

/// Single-threaded server: everything runs on the current thread.
pub struct SingleThreadServer<F, A> {
    factory: F,
    socket_addrs: A,
}

impl<S, F, A> SingleThreadServer<F, A>
where
    S: 'static,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
    F: AsyncFnOnce() -> (S, Router<S>),
{
    pub fn new(socket_addrs: A, factory: F) -> Self {
        Self {
            factory,
            socket_addrs,
        }
    }

    pub fn run(self) {
        try_enable_tracing();
        build_service(self.socket_addrs, (self.factory)(), false);
    }
}

pub fn run<S, A, F>(addrs: A, factory: F)
where
    S: 'static,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
    F: Send + Sync + 'static + AsyncFn() -> (S, Router<S>),
{
    try_enable_tracing();

    let core_ids = core_affinity::get_core_ids().expect("shall succeed on supported platforms");
    spawn_workers(core_ids, &addrs, &Arc::new(factory));
}

pub fn run_with_single_thread<S, A, F>(addrs: A, factory: F)
where
    S: 'static,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
    F: AsyncFnOnce() -> (S, Router<S>),
{
    try_enable_tracing();
    build_service(addrs, factory(), false);
}

fn spawn_workers<S, A, F>(core_ids: Vec<core_affinity::CoreId>, addrs: &A, factory: &Arc<F>)
where
    S: 'static,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
    F: Send + Sync + 'static + AsyncFn() -> (S, Router<S>),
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

fn build_service<S, A>(addrs: A, init: impl Future<Output = (S, Router<S>)>, reuse_port: bool)
where
    S: 'static,
    A: Send + Clone + 'static + ToSocketAddrsAsync,
{
    let app = async {
        // Runs inside the worker's runtime so per-core resources can be created here.
        let (state, router) = init.await;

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
