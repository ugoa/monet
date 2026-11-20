//! Stopping a server.

use std::{
    future::Future,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures::{
    FutureExt,
    channel::oneshot,
    future::{Map, Shared},
};
use polling::Poller;
use tracing::{info, warn};

pub struct Shutdown {
    pub control: Arc<Control>,
    pub signals: bool,
    pub timeout: Duration,
}

/// Shuts a server down, or waits for its shutdown. Get one from
/// [`Server::shutdown_handle`](crate::Server::shutdown_handle), or ask for `&ShutdownHandle` as a
/// state: every worker has it.
#[derive(Clone)]
pub struct ShutdownHandle(pub(crate) Arc<Control>);

impl ShutdownHandle {
    /// Starts a graceful shutdown. The server stops accepting, lets in-flight requests and jobs
    /// finish, and stops by the [shutdown timeout](crate::Server::shutdown_timeout). During startup,
    /// it takes effect once every worker has started.
    pub fn start(&self) {
        self.0.draining.fire();
        self.0.wake_acceptor();
    }

    /// Forces the shutdown: the server stops at once and drops every connection and job.
    pub fn force(&self) {
        self.0.forced.fire();
        self.start();
    }

    /// Resolves once the server has started to stop, so that long-running jobs can finish early.
    pub fn started(&self) -> impl Future<Output = ()> + Send + 'static {
        self.0.draining.wait()
    }
}

pub(crate) struct Control {
    /// Fired once every worker has started.
    pub(crate) ready: Signal,
    pub(crate) draining: Signal,
    pub(crate) forced: Signal,
    pub(crate) poller: OnceLock<Poller>,
}

impl Control {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            ready: Signal::new(),
            draining: Signal::new(),
            forced: Signal::new(),
            poller: OnceLock::new(),
        })
    }

    fn wake_acceptor(&self) {
        if let Some(poller) = self.poller.get() {
            let _ = poller.notify();
        }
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
static HANDLER: OnceLock<()> = OnceLock::new();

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

fn on_signal() {
    let running: Vec<_> = servers().iter().filter_map(Weak::upgrade).collect();
    if running.is_empty() {
        // No server is running, so exit as the default handler would.
        std::process::exit(130);
    }
    for control in running {
        let shutdown = ShutdownHandle(control);
        if shutdown.0.draining.has_fired() {
            warn!("stopping now");
            shutdown.force();
        } else {
            info!("stopping gracefully; signal again to stop now");
            shutdown.start();
        }
    }
}
