use std::{
    cell::RefCell,
    future::Future,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use futures::{
    FutureExt,
    channel::oneshot,
    future::{LocalBoxFuture, Map, Shared},
};
use futures_concurrency::future::Race;
use tracing::{info, warn};

use crate::runtime;

pub(crate) struct ShutdownContext {
    pub(crate) control: Arc<Control>,
    pub(crate) timeout: Duration,
}

#[derive(Clone)]
pub struct ShutdownHandle(pub(crate) Arc<Control>);

impl ShutdownHandle {
    pub fn start(&self) {
        self.0.draining.fire();
        if let Some(waker) = self.0.waker.get() {
            let _ = waker.wake();
        }
    }

    pub fn force(&self) {
        self.0.forced.fire();
        self.start();
    }

    pub fn started(&self) -> impl Future<Output = ()> + Send + use<> {
        self.0.draining.wait()
    }
}

// `Sse` ends its stream when the server starts a graceful stop, because an open event stream
// would otherwise keep every stop waiting until the shutdown timeout. It becomes a response in
// `into_response`, which sees neither the request nor the state, so each worker records its
// server's shutdown here when it starts, and `Sse` reads it from there.
thread_local! {
    /// The shutdown of the server whose worker runs on this thread, if any.
    static WORKER_SHUTDOWN: RefCell<Option<ShutdownHandle>> = const { RefCell::new(None) };
}

/// Marks this thread as a worker of the server that `shutdown` stops.
pub(crate) fn enter_worker(shutdown: ShutdownHandle) {
    WORKER_SHUTDOWN.set(Some(shutdown));
}

/// Resolves when the server of this thread's worker starts a graceful stop, or `None` off a
/// worker thread.
pub(crate) fn worker_shutdown_started() -> Option<impl Future<Output = ()> + 'static> {
    WORKER_SHUTDOWN.with_borrow(|shutdown| shutdown.as_ref().map(ShutdownHandle::started))
}

pub(crate) struct Control {
    pub(crate) ready: Signal,
    pub(crate) draining: Signal,
    pub(crate) forced: Signal,
    pub(crate) waker: OnceLock<mio::Waker>,
}

impl Control {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            ready: Signal::new(),
            draining: Signal::new(),
            forced: Signal::new(),
            waker: OnceLock::new(),
        })
    }
}

type Wait = Map<Shared<oneshot::Receiver<()>>, fn(Result<(), oneshot::Canceled>)>;

pub(crate) struct Signal {
    fired: AtomicBool,
    sender: Mutex<Option<oneshot::Sender<()>>>,
    receiver: Shared<oneshot::Receiver<()>>,
}

impl Signal {
    fn new() -> Self {
        let (sender, receiver) = oneshot::channel();
        Self {
            fired: AtomicBool::new(false),
            sender: Mutex::new(Some(sender)),
            receiver: receiver.shared(),
        }
    }

    pub(crate) fn fire(&self) {
        self.fired.store(true, Ordering::Release);
        if let Some(sender) = self.sender.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = sender.send(());
        }
    }

    pub(crate) fn has_fired(&self) -> bool {
        self.fired.load(Ordering::Acquire)
    }

    pub(crate) fn wait(&self) -> Wait {
        self.receiver.clone().map(|_| ())
    }
}

static SERVERS: Mutex<Vec<Weak<Control>>> = Mutex::new(Vec::new());

/// Monet allows multiple Server instance to run, when a second server trying
/// to install again the handler, ctrlc throws MultipleHandlers error,
/// we take this as normal situation and register the 2nd server to the list
/// so later when shutdown signal received it will still notified.
///
/// However, if user installs the handler before the Server,
/// ```no_run
/// fn main() {
///     ctrlc::set_handler(|| println!("bye")).unwrap();
///     Server::new(app).run();
/// ```
/// The server's handler will not be registered and user won't be able to shutdown
/// via OS signals (SIGINT, SIGTERM)
pub(crate) fn watch_os_signal(control: &Arc<Control>) -> SignalGuard {
    match ctrlc::set_handler(on_signal) {
        Ok(()) | Err(ctrlc::Error::MultipleHandlers) => {
            warn!("A previous shutddown handler has been registered already")
        }
        Err(e) => panic!(
            "cannot handle SIGINT and SIGTERM: {e}; call `disable_signal` to run without them"
        ),
    }
    servers().push(Arc::downgrade(control));
    SignalGuard(Arc::downgrade(control))
}

/// What starts a graceful stop, besides a [`ShutdownHandle`].
pub(crate) enum ShutdownSignal {
    /// `SIGINT` and `SIGTERM`, the default.
    Os,
    /// The future from [`Server::shutdown_signal`](crate::Server::shutdown_signal).
    Custom(CustomSignalFn),
    /// Nothing, after [`Server::disable_signal`](crate::Server::disable_signal).
    None,
}

/// The future from [`Server::shutdown_signal`](crate::Server::shutdown_signal), made on the thread
/// that polls it, so it needn't be `Send`.
pub(crate) type CustomSignalFn = Box<dyn FnOnce() -> LocalBoxFuture<'static, ()> + Send>;

/// Starts a graceful stop when the future from
/// [`Server::shutdown_signal`](crate::Server::shutdown_signal) returns. The future runs on a thread
/// of its own, which ends when the server starts to stop for any reason.
pub(crate) fn watch_custom_signal(signal: CustomSignalFn, control: &Arc<Control>) {
    let shutdown = ShutdownHandle(Arc::clone(control));
    thread::spawn(move || {
        let stopped = shutdown.started();
        let signal = signal();
        if runtime::block_on((signal.map(|_| true), stopped.map(|_| false)).race()) {
            info!(
                target: "monet::server",
                "the shutdown signal fired; stopping gracefully"
            );
            shutdown.start();
        }
    });
}

#[must_use = "the server leaves the OS signal handler's list when this is dropped"]
pub(crate) struct SignalGuard(Weak<Control>);

impl Drop for SignalGuard {
    fn drop(&mut self) {
        servers().retain(|server| !server.ptr_eq(&self.0) && server.strong_count() > 0);
    }
}

fn servers() -> std::sync::MutexGuard<'static, Vec<Weak<Control>>> {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The registered servers whose workers have all started. A signal before then ends the process,
/// as a graceful stop would wait for an app factory that may never return.
fn started_servers() -> Vec<Arc<Control>> {
    servers()
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|control| control.ready.has_fired())
        .collect()
}

fn on_signal() {
    let running = started_servers();
    if running.is_empty() {
        // The shell's exit status for a process stopped by SIGINT: 128 + 2.
        std::process::exit(130);
    }
    for control in running {
        let shutdown = ShutdownHandle(control);
        if shutdown.0.draining.has_fired() {
            warn!(target: "monet::server", "stopping now");
            shutdown.force();
        } else {
            info!(target: "monet::server", "stopping gracefully; signal again to stop now");
            shutdown.start();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signal_skips_a_server_until_its_workers_have_started() {
        let control = Control::new();
        servers().push(Arc::downgrade(&control));
        let _guard = SignalGuard(Arc::downgrade(&control));
        let listed = || started_servers().iter().any(|c| Arc::ptr_eq(c, &control));

        assert!(!listed());
        control.ready.fire();
        assert!(listed());
    }
}
