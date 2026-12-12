use std::{
    marker::PhantomData,
    panic::{AssertUnwindSafe, Location},
    sync::Arc,
    time::{Duration, Instant},
};

use futures_concurrency::{future::FutureGroup, prelude::*};
use futures_util::{FutureExt, StreamExt, future::LocalBoxFuture};
use tracing::{error, info, warn};

use crate::{
    runtime,
    shutdown::{Control, ShutdownHandle},
    worker::panic_message,
};

/// A task's future, made by `start`, and where the application passed it to `Server::spawn`.
type StartedTask<'h> = (LocalBoxFuture<'h, ()>, &'static Location<'static>);

#[doc(hidden)]
pub trait PendingTasks {
    fn is_empty(&self) -> bool;

    fn start<'h>(self, shutdown: &'h ShutdownHandle, tasks: &mut Vec<StartedTask<'h>>)
    where
        Self: 'h;
}

impl PendingTasks for () {
    fn is_empty(&self) -> bool {
        true
    }

    fn start<'h>(self, _shutdown: &'h ShutdownHandle, _tasks: &mut Vec<StartedTask<'h>>)
    where
        Self: 'h,
    {
    }
}

impl<B, J, K> PendingTasks for (B, PendingTask<J, K>)
where
    B: PendingTasks,
    J: IntoServerTask<K>,
{
    fn is_empty(&self) -> bool {
        false
    }

    fn start<'h>(self, shutdown: &'h ShutdownHandle, tasks: &mut Vec<StartedTask<'h>>)
    where
        Self: 'h,
    {
        let (before, PendingTask(task, location, _)) = self;
        before.start(shutdown, tasks);
        tasks.push((task.start(shutdown), location));
    }
}

#[doc(hidden)]
pub struct PendingTask<J, K>(
    pub(crate) J,
    pub(crate) &'static Location<'static>,
    pub(crate) PhantomData<fn() -> K>,
);

#[doc(hidden)]
pub struct FutureForm;
#[doc(hidden)]
pub struct NoArgsForm;
#[doc(hidden)]
pub struct HandleForm;

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be spawned on the server",
    label = "not a server task",
    note = "a server task is a future (`async {{ .. }}`), an async closure without arguments \
            (`async || {{ .. }}`), or one that takes the server's handle: \
            `async |shutdown: &ShutdownHandle| {{ .. }}`"
)]
pub trait IntoServerTask<K> {
    fn start<'h>(self, shutdown: &'h ShutdownHandle) -> LocalBoxFuture<'h, ()>
    where
        Self: 'h;
}

impl<F> IntoServerTask<FutureForm> for F
where
    F: Future<Output = ()>,
{
    fn start<'h>(self, _shutdown: &'h ShutdownHandle) -> LocalBoxFuture<'h, ()>
    where
        Self: 'h,
    {
        Box::pin(self)
    }
}

impl<F> IntoServerTask<NoArgsForm> for F
where
    F: AsyncFnOnce(),
{
    fn start<'h>(self, _shutdown: &'h ShutdownHandle) -> LocalBoxFuture<'h, ()>
    where
        Self: 'h,
    {
        Box::pin(self())
    }
}

impl<F> IntoServerTask<HandleForm> for F
where
    F: AsyncFnOnce(&ShutdownHandle),
{
    fn start<'h>(self, shutdown: &'h ShutdownHandle) -> LocalBoxFuture<'h, ()>
    where
        Self: 'h,
    {
        Box::pin(self(shutdown))
    }
}

enum End {
    Done,
    Timeout,
    Forced,
}

pub(crate) fn run(tasks: impl PendingTasks, control: &Arc<Control>, timeout: Duration) {
    runtime::block_on(async {
        let ready = control.ready.wait().map(|_| true);
        let stopped = control.draining.wait().map(|_| false);
        if !(ready, stopped).race().await || control.draining.has_fired() {
            return;
        }

        let shutdown = ShutdownHandle(Arc::clone(control));
        let mut started = Vec::new();
        tasks.start(&shutdown, &mut started);
        let mut group = FutureGroup::new();
        for (task, location) in started {
            info!(target: "monet::server::task", at = %location, "server task started");
            let start = Instant::now();
            group.insert(async move {
                match AssertUnwindSafe(task).catch_unwind().await {
                    Ok(()) => info!(
                        target: "monet::server::task",
                        at = %location,
                        "server task finished in {:.1?}",
                        start.elapsed()
                    ),
                    Err(panic) => error!(
                        target: "monet::server::task",
                        at = %location,
                        "server task panicked: {}",
                        panic_message(&*panic)
                    ),
                }
            });
        }

        let done = async {
            while group.next().await.is_some() {}
            End::Done
        };
        let deadline = async {
            control.draining.wait().await;
            runtime::sleep(timeout).await;
            End::Timeout
        };
        let forced = control.forced.wait().map(|_| End::Forced);

        let end = (done, deadline, forced).race().await;
        let left = group.len();
        match end {
            End::Done => {}
            End::Timeout => warn!(
                target: "monet::server::task",
                "The shutdown timeout has passed: dropping {left} server task(s)"
            ),
            End::Forced => {
                warn!(target: "monet::server::task", "Stopping now: dropping {left} server task(s)")
            }
        }
    });
}
