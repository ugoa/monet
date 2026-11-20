//! Stopping a server: [`ServerHandle`], and the handling of SIGINT and SIGTERM.

use std::{
    future::Future,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use futures::{
    FutureExt,
    channel::oneshot,
    future::{Map, Shared},
};
use polling::Poller;
use tracing::{info, warn};

/// Stops a server, or waits for it to stop.
///
/// Get one from [`Server::handle`](crate::Server::handle) before the server runs. Handlers,
/// middlewares and jobs can also ask for one as a state, `&ServerHandle`: every worker has it.
/// Clones refer to the same server.
///
/// ```ignore
/// async fn quit(_req: Request, server: &ServerHandle) -> &'static str {
///     server.stop();
///     "stopping\n"
/// }
/// ```
#[derive(Clone)]
pub struct ServerHandle(pub(crate) Arc<Control>);

impl ServerHandle {
    /// Stops the server gracefully.
    ///
    /// The server stops accepting connections. In-flight requests finish, and each connection
    /// closes once it is idle. The workers then stop when their connections and background jobs
    /// are done, or when the [shutdown timeout](crate::Server::shutdown_timeout) has passed.
    ///
    /// A stop requested while the server is starting takes effect once every worker has started.
    pub fn stop(&self) {
        self.0.draining.fire();
        self.0.wake_acceptor();
    }

    /// Stops the server now. The workers drop every connection and job that is still running.
    pub fn stop_now(&self) {
        self.0.forced.fire();
        self.stop();
    }

    /// Waits until the server has started to stop, gracefully or not.
    ///
    /// Long-running work uses it to finish early instead of being dropped at the deadline, such
    /// as a job that loops or a response that streams forever. It doesn't delay the shutdown.
    ///
    /// ```ignore
    /// let tick = async || { sleep(Duration::from_secs(5)).await; true };
    /// let stop = async || { server.draining().await; false };
    /// while (tick(), stop()).race().await {
    ///     report();
    /// }
    /// ```
    pub fn draining(&self) -> impl Future<Output = ()> + Send + 'static {
        self.0.draining.wait()
    }
}

/// The state that a server shares with its handles, its workers and the signal handler.
pub(crate) struct Control {
    pub(crate) draining: Signal,
    pub(crate) forced: Signal,
    /// Set by the acceptor, so that a stop request can wake it.
    pub(crate) poller: OnceLock<Poller>,
}

impl Control {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            draining: Signal::new(),
            forced: Signal::new(),
            poller: OnceLock::new(),
        })
    }

    fn wake_acceptor(&self) {
        // Before the acceptor sets the poller, it has not started to wait yet. It checks the
        // `draining` signal before each wait, so it can't miss the request.
        if let Some(poller) = self.poller.get() {
            let _ = poller.notify();
        }
    }
}

type Wait = Map<Shared<oneshot::Receiver<()>>, fn(Result<(), oneshot::Canceled>)>;

/// A one-time event that any number of futures, on any thread, can wait for.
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

    /// Resolves once the signal has fired. Dropping it unregisters its waker.
    pub(crate) fn wait(&self) -> Wait {
        self.receiver.clone().map(|_| ())
    }
}

/// The servers that receive SIGINT and SIGTERM. The handler is installed once per process.
static SERVERS: Mutex<Vec<Weak<Control>>> = Mutex::new(Vec::new());
static HANDLER: OnceLock<()> = OnceLock::new();

/// Makes `control` receive the signals until the guard is dropped.
pub(crate) fn watch_signals(control: &Arc<Control>) -> SignalGuard {
    HANDLER.get_or_init(|| {
        if let Err(e) = ctrlc::set_handler(on_signal) {
            warn!("cannot handle SIGINT and SIGTERM: {e}; call `disable_signals` to stop this");
        }
    });
    servers().push(Arc::downgrade(control));
    SignalGuard(Arc::downgrade(control))
}

pub(crate) struct SignalGuard(Weak<Control>);

impl Drop for SignalGuard {
    fn drop(&mut self) {
        servers().retain(|server| !server.ptr_eq(&self.0) && server.strong_count() > 0);
    }
}

fn servers() -> std::sync::MutexGuard<'static, Vec<Weak<Control>>> {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The first signal stops each server gracefully, and the next one forces it.
fn on_signal() {
    let running: Vec<_> = servers().iter().filter_map(Weak::upgrade).collect();
    if running.is_empty() {
        // No server is running, so behave as if no handler had been installed.
        std::process::exit(130);
    }
    for control in running {
        let handle = ServerHandle(control);
        if handle.0.draining.has_fired() {
            warn!("stopping now");
            handle.stop_now();
        } else {
            info!("stopping gracefully; signal again to stop now");
            handle.stop();
        }
    }
}
