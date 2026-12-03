use std::{
    future::Future, marker::PhantomData, panic::AssertUnwindSafe, pin::Pin, sync::Arc,
    time::Duration,
};

use futures_concurrency::{future::FutureGroup, prelude::*};
use futures_util::{FutureExt, StreamExt};
use tracing::{error, warn};

use crate::{
    runtime,
    shutdown::{Control, ShutdownHandle},
};

type JobFut<'h> = Pin<Box<dyn Future<Output = ()> + 'h>>;

#[doc(hidden)]
pub trait ReadyJobs {
    fn is_empty(&self) -> bool;

    fn start<'h>(self, shutdown: &'h ShutdownHandle, jobs: &mut Vec<JobFut<'h>>)
    where
        Self: 'h;
}

impl ReadyJobs for () {
    fn is_empty(&self) -> bool {
        true
    }

    fn start<'h>(self, _shutdown: &'h ShutdownHandle, _jobs: &mut Vec<JobFut<'h>>)
    where
        Self: 'h,
    {
    }
}

impl<B, J, K> ReadyJobs for (B, Ready<J, K>)
where
    B: ReadyJobs,
    J: ReadyJob<K>,
{
    fn is_empty(&self) -> bool {
        false
    }

    fn start<'h>(self, shutdown: &'h ShutdownHandle, jobs: &mut Vec<JobFut<'h>>)
    where
        Self: 'h,
    {
        let (before, Ready(job, _)) = self;
        before.start(shutdown, jobs);
        jobs.push(job.start(shutdown));
    }
}

#[doc(hidden)]
pub struct Ready<J, K>(pub(crate) J, pub(crate) PhantomData<fn() -> K>);

#[doc(hidden)]
pub struct FutureForm;
#[doc(hidden)]
pub struct NoArgsForm;
#[doc(hidden)]
pub struct HandleForm;

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as an `on_ready` job",
    label = "not an `on_ready` job",
    note = "an `on_ready` job is a future (`async {{ .. }}`), an async closure without arguments \
            (`async || {{ .. }}`), or one that takes the server's handle: \
            `async |shutdown: &ShutdownHandle| {{ .. }}`"
)]
pub trait ReadyJob<K> {
    fn start<'h>(self, shutdown: &'h ShutdownHandle) -> JobFut<'h>
    where
        Self: 'h;
}

impl<F> ReadyJob<FutureForm> for F
where
    F: Future<Output = ()>,
{
    fn start<'h>(self, _shutdown: &'h ShutdownHandle) -> JobFut<'h>
    where
        Self: 'h,
    {
        Box::pin(self)
    }
}

impl<F> ReadyJob<NoArgsForm> for F
where
    F: AsyncFnOnce(),
{
    fn start<'h>(self, _shutdown: &'h ShutdownHandle) -> JobFut<'h>
    where
        Self: 'h,
    {
        Box::pin(self())
    }
}

impl<F> ReadyJob<HandleForm> for F
where
    F: AsyncFnOnce(&ShutdownHandle),
{
    fn start<'h>(self, shutdown: &'h ShutdownHandle) -> JobFut<'h>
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

pub(crate) fn run(jobs: impl ReadyJobs, control: &Arc<Control>, timeout: Duration) {
    runtime::block_on(async {
        let ready = control.ready.wait().map(|_| true);
        let stopped = control.draining.wait().map(|_| false);
        if !(ready, stopped).race().await || control.draining.has_fired() {
            return;
        }

        let shutdown = ShutdownHandle(Arc::clone(control));
        let mut started = Vec::new();
        jobs.start(&shutdown, &mut started);
        let mut group = FutureGroup::new();
        for job in started {
            group.insert(AssertUnwindSafe(job).catch_unwind());
        }

        let done = async {
            while let Some(result) = group.next().await {
                if result.is_err() {
                    error!("an `on_ready` job panicked");
                }
            }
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
            End::Timeout => {
                warn!("The shutdown timeout has passed: dropping {left} `on_ready` job(s)")
            }
            End::Forced => warn!("Stopping now: dropping {left} `on_ready` job(s)"),
        }
    });
}
