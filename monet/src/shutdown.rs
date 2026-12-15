use std::{
    cell::RefCell,
    future::Future,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use futures::{
    FutureExt,
    channel::oneshot,
    future::{LocalBoxFuture, Map, Shared},
};
use futures_concurrency::future::Race;
use tracing::{info, warn};

use crate::runtime;

#[derive(Clone)]
pub struct ShutdownHandle(Arc<Control>);

impl ShutdownHandle {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Control {
            ready: Event::new(),
            draining: Event::new(),
            forced: Event::new(),
            waker: OnceLock::new(),
        }))
    }

    pub fn trigger(&self) {
        self.0.draining.fire();
        if let Some(waker) = self.0.waker.get() {
            let _ = waker.wake();
        }
    }

    pub fn force(&self) {
        self.0.forced.fire();
        self.trigger();
    }

    pub fn triggered(&self) -> impl Future<Output = ()> + Send + use<> {
        self.0.draining.wait()
    }

    pub(crate) fn is_triggered(&self) -> bool {
        self.0.draining.has_fired()
    }

    pub(crate) fn is_forced(&self) -> bool {
        self.0.forced.has_fired()
    }

    pub(crate) fn wait_forced(&self) -> impl Future<Output = ()> + Send + use<> {
        self.0.forced.wait()
    }

    /// Marks that every worker has started.
    pub(crate) fn mark_ready(&self) {
        self.0.ready.fire();
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.0.ready.has_fired()
    }

    pub(crate) fn wait_ready(&self) -> impl Future<Output = ()> + Send + use<> {
        self.0.ready.wait()
    }

    /// Sets the waker that `trigger` uses to wake the acceptor.
    pub(crate) fn set_waker(&self, waker: mio::Waker) {
        let _ = self.0.waker.set(waker);
    }

    /// Whether both handles stop the same server.
    pub(crate) fn same_server(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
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
    WORKER_SHUTDOWN.with_borrow(|shutdown| shutdown.as_ref().map(ShutdownHandle::triggered))
}

/// The events that one server's threads fire and wait on: its workers are ready, and its stop was
/// triggered or forced. Every [`ShutdownHandle`] of that server shares it.
struct Control {
    ready: Event,
    draining: Event,
    forced: Event,
    waker: OnceLock<mio::Waker>,
}

type Wait = Map<Shared<oneshot::Receiver<()>>, fn(Result<(), oneshot::Canceled>)>;

struct Event {
    fired: AtomicBool,
    sender: Mutex<Option<oneshot::Sender<()>>>,
    receiver: Shared<oneshot::Receiver<()>>,
}

impl Event {
    fn new() -> Self {
        let (sender, receiver) = oneshot::channel();
        Self {
            fired: AtomicBool::new(false),
            sender: Mutex::new(Some(sender)),
            receiver: receiver.shared(),
        }
    }

    fn fire(&self) {
        self.fired.store(true, Ordering::Release);
        if let Some(sender) = self.sender.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = sender.send(());
        }
    }

    fn has_fired(&self) -> bool {
        self.fired.load(Ordering::Acquire)
    }

    fn wait(&self) -> Wait {
        self.receiver.clone().map(|_| ())
    }
}

static SERVERS: Mutex<Vec<ShutdownHandle>> = Mutex::new(Vec::new());

/// Monet allows several servers to run in one process. When a later server tries to install the
/// handler again, `ctrlc` returns `MultipleHandlers`. That is fine and the 2nd server is
/// still added and gets the signals as expected.
///
/// However, if the app installs its own `ctrlc` handler before the server starts,
/// monet's `handle_os_signal` is never installed, and `SIGINT` and `SIGTERM` won't stop the server.
/// ```
/// fn main() {
///     ctrlc::set_handler(|| println!("bye")).unwrap();
///     Server::new(app).run();
/// }
/// ```
pub(crate) fn watch_os_signal(shutdown: &ShutdownHandle) -> SignalGuard {
    match ctrlc::set_handler(handle_os_signal) {
        Ok(()) | Err(ctrlc::Error::MultipleHandlers) => {}
        Err(e) => panic!(
            "cannot handle SIGINT and SIGTERM: {e}; call `disable_signal` to run without them"
        ),
    }
    servers().push(shutdown.clone());
    SignalGuard(shutdown.clone())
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
pub(crate) fn watch_custom_signal(signal: CustomSignalFn, shutdown: &ShutdownHandle) {
    let shutdown = shutdown.clone();
    thread::spawn(move || {
        let stopped = shutdown.triggered();
        let signal = signal();
        if runtime::block_on((signal.map(|_| true), stopped.map(|_| false)).race()) {
            info!(
                target: "monet::server",
                "the shutdown signal fired; stopping gracefully"
            );
            shutdown.trigger();
        }
    });
}

#[must_use = "the server leaves the OS signal handler's list when this is dropped"]
pub(crate) struct SignalGuard(ShutdownHandle);

impl Drop for SignalGuard {
    fn drop(&mut self) {
        servers().retain(|server| !server.same_server(&self.0));
    }
}

fn servers() -> std::sync::MutexGuard<'static, Vec<ShutdownHandle>> {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The registered servers whose workers have all started. A signal before then ends the process,
/// as a graceful stop would wait for an app factory that may never return.
fn ready_servers() -> Vec<ShutdownHandle> {
    servers()
        .iter()
        .filter(|shutdown| shutdown.is_ready())
        .cloned()
        .collect()
}

fn handle_os_signal() {
    let ready_servers = ready_servers();
    if ready_servers.is_empty() {
        std::process::exit(130);
    }
    for shutdown in ready_servers {
        if shutdown.is_triggered() {
            warn!(target: "monet::server", "stopping now");
            shutdown.force();
        } else {
            info!(target: "monet::server", "stopping gracefully; signal again to stop now");
            shutdown.trigger();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signal_skips_a_server_until_its_workers_have_started() {
        let shutdown = ShutdownHandle::new();
        servers().push(shutdown.clone());
        let _guard = SignalGuard(shutdown.clone());
        let listed = || ready_servers().iter().any(|s| s.same_server(&shutdown));

        assert!(!listed());
        shutdown.mark_ready();
        assert!(listed());
    }
}
