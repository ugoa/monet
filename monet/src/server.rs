use std::{
    future::Future,
    marker::PhantomData,
    net::{SocketAddr, TcpListener, ToSocketAddrs},
    pin::Pin,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use futures_concurrency::future::Race;
use futures_util::FutureExt;
use tracing::trace;

use crate::{
    Router, acceptor,
    on_ready::{self, Ready, ReadyJob, ReadyJobs},
    runtime,
    shutdown::{Control, Shutdown, ShutdownHandle},
    state::States,
    worker,
};

const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);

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

pub struct Unbound;

#[diagnostic::on_unimplemented(
    message = "this server has no address to listen on, or `{Self}` is not a usable address",
    label = "call `.bind(addr)` before `.run()`"
)]
pub trait ListenAddr: ToSocketAddrs {}

impl<A: ToSocketAddrs> ListenAddr for A {}

#[doc(hidden)]
pub struct SyncFactory;

#[doc(hidden)]
pub struct AsyncFactory;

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

pub struct Server<F, A = Unbound, M = SyncFactory, B = ()> {
    factory: Arc<F>,
    socket_addrs: A,
    workers: usize,
    control: Arc<Control>,
    signals: bool,
    shutdown_signal: Option<ShutdownSignal>,
    shutdown_timeout: Duration,
    header_read_timeout: Option<Duration>,
    on_ready: B,
    _marker: PhantomData<fn() -> M>,
}

type ShutdownSignal = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()>>> + Send>;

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
            header_read_timeout: Some(DEFAULT_HEADER_READ_TIMEOUT),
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
            header_read_timeout: self.header_read_timeout,
            on_ready: self.on_ready,
            _marker: PhantomData,
        }
    }

    pub fn workers(mut self, num: usize) -> Self {
        self.workers = num;
        self
    }

    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// How long a client may take to send the headers of a request, 30 seconds by default. A
    /// client that is slower, whether by accident or to hold connections open, is disconnected
    /// without a response. The time also runs while a kept-alive connection waits for its next
    /// request, so an idle connection is closed after it too. `None` turns the limit off.
    pub fn header_read_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.header_read_timeout = timeout.into();
        self
    }

    pub fn disable_signals(mut self) -> Self {
        self.signals = false;
        self
    }

    /// Stops the server gracefully when the future of `signal` resolves, instead of on SIGINT
    /// and SIGTERM. `signal` is an async closure or an `async fn`, such as
    /// `.shutdown_signal(stop_trigger)`. It is called on a thread of its own, inside that thread's
    /// runtime, so its future needn't be `Send`, and it can create the runtime's signal and timer
    /// futures.
    pub fn shutdown_signal(mut self, signal: impl AsyncFnOnce() + Send + 'static) -> Self {
        self.signals = false;
        self.shutdown_signal = Some(Box::new(move || Box::pin(async move { signal().await })));
        self
    }

    pub fn on_ready<J, K>(self, job: J) -> Server<F, A, M, (B, Ready<J, K>)>
    where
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
            header_read_timeout: self.header_read_timeout,
            on_ready: (self.on_ready, Ready(job, PhantomData)),
            _marker: PhantomData,
        }
    }

    pub fn shutdown_handle(&self) -> ShutdownHandle {
        ShutdownHandle(Arc::clone(&self.control))
    }

    pub fn run(self)
    where
        A: ListenAddr,
    {
        let mut core_ids = core_affinity::get_core_ids().expect("no reason to fail");
        if self.workers > 0 && self.workers < core_ids.len() {
            core_ids.truncate(self.workers);
        }

        let factory = self.factory;
        let app_factory = async move || factory.build().await;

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
                let signal = signal();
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
            self.header_read_timeout,
        );
        shutdown.control.draining.fire();
    }
}

fn spawn_workers<R, F, B>(
    core_ids: Vec<core_affinity::CoreId>,
    listener: TcpListener,
    factory: &Arc<F>,
    on_ready: B,
    shutdown: &Shutdown,
    header_read_timeout: Option<Duration>,
) where
    B: ReadyJobs,
    R: IntoApp,
    F: Send + Sync + 'static + AsyncFn() -> R,
{
    let (acceptor, inboxes) = acceptor::channels(core_ids.len());
    let (ready_tx, ready_rx) = mpsc::channel();

    let _signals = thread::scope(|scope| {
        for (core_id, inbox) in core_ids.into_iter().zip(inboxes) {
            let factory = Arc::clone(factory);
            let ready = ready_tx.clone();

            scope.spawn(move || {
                trace!("Starting Worker thread {:?} ", core_id.id);

                core_affinity::set_for_current(core_id);

                worker::run(
                    async move { factory().await },
                    inbox,
                    ready,
                    shutdown,
                    header_read_timeout,
                );
            });
        }
        drop(ready_tx);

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
