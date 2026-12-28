use std::{
    marker::PhantomData,
    panic::{AssertUnwindSafe, Location},
    time::{Duration, Instant},
};

use futures::{FutureExt, StreamExt, future::LocalBoxFuture};
use futures_concurrency::{future::FutureGroup, prelude::*};
use tracing::{error, info, warn};

use crate::{control::Control, runtime, worker::panic_message};

/// A task's future, made by `start`, and where the application passed it to `Server::spawn`.
type StartedTask<'h> = (LocalBoxFuture<'h, ()>, &'static Location<'static>);

#[doc(hidden)]
pub trait PendingTasks {
    fn is_empty(&self) -> bool;

    fn start<'h>(self, control: &'h Control, tasks: &mut Vec<StartedTask<'h>>)
    where
        Self: 'h;
}

impl PendingTasks for () {
    fn is_empty(&self) -> bool {
        true
    }

    fn start<'h>(self, _control: &'h Control, _tasks: &mut Vec<StartedTask<'h>>)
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

    fn start<'h>(self, control: &'h Control, tasks: &mut Vec<StartedTask<'h>>)
    where
        Self: 'h,
    {
        let (before, PendingTask(task, location, _)) = self;
        before.start(control, tasks);
        tasks.push((task.start(control), location));
    }
}

#[doc(hidden)]
pub struct PendingTask<J, K>(
    pub(crate) J,
    pub(crate) &'static Location<'static>,
    pub(crate) PhantomData<fn() -> K>,
);

#[doc(hidden)]
pub struct FutureMarker;
#[doc(hidden)]
pub struct NoStateMarker;
#[doc(hidden)]
pub struct ControlMarker;

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be spawned on the server",
    label = "not a server task",
    note = "a server task is a future (`async {{ .. }}`), an async closure without arguments \
            (`async || {{ .. }}`), or one that takes the server's control: \
            `async |control: &Control| {{ .. }}`"
)]
pub trait IntoServerTask<K> {
    fn start<'h>(self, control: &'h Control) -> LocalBoxFuture<'h, ()>
    where
        Self: 'h;
}

impl<F> IntoServerTask<FutureMarker> for F
where
    F: Future<Output = ()>,
{
    fn start<'h>(self, _control: &'h Control) -> LocalBoxFuture<'h, ()>
    where
        Self: 'h,
    {
        Box::pin(self)
    }
}

impl<F> IntoServerTask<NoStateMarker> for F
where
    F: AsyncFnOnce(),
{
    fn start<'h>(self, _control: &'h Control) -> LocalBoxFuture<'h, ()>
    where
        Self: 'h,
    {
        Box::pin(self())
    }
}

impl<F> IntoServerTask<ControlMarker> for F
where
    F: AsyncFnOnce(&Control),
{
    fn start<'h>(self, control: &'h Control) -> LocalBoxFuture<'h, ()>
    where
        Self: 'h,
    {
        Box::pin(self(control))
    }
}

enum End {
    Done,
    Timeout,
    Forced,
}

pub(crate) fn run(tasks: impl PendingTasks, control: &Control, timeout: Duration) {
    runtime::block_on(async {
        let ready = control.workers_ready().map(|_| true);
        let stopped = control.shutdown_triggered().map(|_| false);
        if !(ready, stopped).race().await || control.is_shutdown_triggered() {
            return;
        }

        let mut started = Vec::new();
        tasks.start(control, &mut started);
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
            control.shutdown_triggered().await;
            runtime::sleep(timeout).await;
            End::Timeout
        };
        let forced = control.shutdown_forced().map(|_| End::Forced);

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
