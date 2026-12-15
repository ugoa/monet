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

/// Controls a server from any thread: starts a graceful or an immediate shutdown, and tells when
/// one begins.
///
/// Clones control the same server. [`Server::control`](crate::Server::control) gives one before the
/// server runs, and handlers, worker tasks and server tasks can take `&Control` as a state. See
/// [Graceful shutdown](crate::Server#graceful-shutdown) for more details.
#[derive(Clone)]
pub struct Control(Arc<ControlInner>);

impl Control {
    pub(crate) fn new() -> Self {
        Self(Arc::new(ControlInner {
            workers_ready: Event::new(),
            shutdown_triggered: Event::new(),
            shutdown_forced: Event::new(),
            waker: OnceLock::new(),
        }))
    }

    /// Starts a graceful shutdown: the server stops accepting connections, lets open requests and
    /// tasks finish within its shutdown timeout, then returns from `run`. Calling it again does
    /// nothing.
    pub fn trigger_shutdown(&self) {
        self.0.shutdown_triggered.fire();
        if let Some(waker) = self.0.waker.get() {
            let _ = waker.wake();
        }
    }

    /// Shuts the server down now, dropping open connections and tasks without waiting for the
    /// shutdown timeout.
    pub fn force_shutdown(&self) {
        self.0.shutdown_forced.fire();
        self.trigger_shutdown();
    }

    /// Resolves once a shutdown has begun, whatever started it: any clone of this `Control`, an OS
    /// signal, or the server's shutdown signal. Long-running work can await it to finish early.
    pub fn shutdown_triggered(&self) -> impl Future<Output = ()> + Send + use<> {
        self.0.shutdown_triggered.wait()
    }

    pub(crate) fn is_shutdown_triggered(&self) -> bool {
        self.0.shutdown_triggered.has_fired()
    }

    pub(crate) fn is_shutdown_forced(&self) -> bool {
        self.0.shutdown_forced.has_fired()
    }

    pub(crate) fn shutdown_forced(&self) -> impl Future<Output = ()> + Send + use<> {
        self.0.shutdown_forced.wait()
    }

    /// Marks that every worker has started.
    pub(crate) fn mark_workers_ready(&self) {
        self.0.workers_ready.fire();
    }

    pub(crate) fn are_workers_ready(&self) -> bool {
        self.0.workers_ready.has_fired()
    }

    pub(crate) fn workers_ready(&self) -> impl Future<Output = ()> + Send + use<> {
        self.0.workers_ready.wait()
    }

    /// Sets the waker that `trigger_shutdown` uses to wake the acceptor.
    pub(crate) fn set_waker(&self, waker: mio::Waker) {
        let _ = self.0.waker.set(waker);
    }

    /// Whether both control the same server.
    pub(crate) fn same_server(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

// `Sse` ends its stream when the server starts a graceful stop, because an open event stream
// would otherwise keep every stop waiting until the shutdown timeout. It becomes a response in
// `into_response`, which sees neither the request nor the state, so each worker records its
// server's shutdown here when it starts, and `Sse` reads it from there.
thread_local! {
    /// The control of the server whose worker runs on this thread, if any.
    static WORKER_CONTROL: RefCell<Option<Control>> = const { RefCell::new(None) };
}

/// Marks this thread as a worker of the server that `control` controls.
pub(crate) fn enter_worker(control: Control) {
    WORKER_CONTROL.set(Some(control));
}

/// Resolves when the server of this thread's worker starts a graceful stop, or `None` off a
/// worker thread.
pub(crate) fn worker_shutdown_triggered() -> Option<impl Future<Output = ()> + 'static> {
    WORKER_CONTROL.with_borrow(|control| control.as_ref().map(Control::shutdown_triggered))
}

/// The events that one server's threads fire and wait on: its workers are ready, and its stop was
/// triggered or forced. Every [`Control`] of that server shares it.
struct ControlInner {
    workers_ready: Event,
    shutdown_triggered: Event,
    shutdown_forced: Event,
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

static SERVERS: Mutex<Vec<Control>> = Mutex::new(Vec::new());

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
pub(crate) fn watch_os_signal(control: &Control) -> SignalGuard {
    match ctrlc::set_handler(handle_os_signal) {
        Ok(()) | Err(ctrlc::Error::MultipleHandlers) => {}
        Err(e) => panic!(
            "cannot handle SIGINT and SIGTERM: {e}; call `disable_signal` to run without them"
        ),
    }
    servers().push(control.clone());
    SignalGuard(control.clone())
}

/// What starts a graceful stop, besides a [`Control`].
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
pub(crate) fn watch_custom_signal(signal: CustomSignalFn, control: &Control) {
    let control = control.clone();
    thread::spawn(move || {
        let stopped = control.shutdown_triggered();
        let signal = signal();
        if runtime::block_on((signal.map(|_| true), stopped.map(|_| false)).race()) {
            info!(
                target: "monet::server",
                "the shutdown signal fired; stopping gracefully"
            );
            control.trigger_shutdown();
        }
    });
}

#[must_use = "the server leaves the OS signal handler's list when this is dropped"]
pub(crate) struct SignalGuard(Control);

impl Drop for SignalGuard {
    fn drop(&mut self) {
        servers().retain(|server| !server.same_server(&self.0));
    }
}

fn servers() -> std::sync::MutexGuard<'static, Vec<Control>> {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The registered servers whose workers have all started. A signal before then ends the process,
/// as a graceful stop would wait for an app factory that may never return.
fn ready_servers() -> Vec<Control> {
    servers()
        .iter()
        .filter(|control| control.are_workers_ready())
        .cloned()
        .collect()
}

fn handle_os_signal() {
    let ready_servers = ready_servers();
    if ready_servers.is_empty() {
        std::process::exit(130);
    }
    for control in ready_servers {
        if control.is_shutdown_triggered() {
            warn!(target: "monet::server", "stopping now");
            control.force_shutdown();
        } else {
            info!(target: "monet::server", "stopping gracefully; signal again to stop now");
            control.trigger_shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signal_skips_a_server_until_its_workers_have_started() {
        let control = Control::new();
        servers().push(control.clone());
        let _guard = SignalGuard(control.clone());
        let listed = || ready_servers().iter().any(|c| c.same_server(&control));

        assert!(!listed());
        control.mark_workers_ready();
        assert!(listed());
    }
}
