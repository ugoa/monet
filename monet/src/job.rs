use std::{
    future::Future,
    marker::PhantomData,
    panic::{AssertUnwindSafe, Location},
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_concurrency::{future::FutureGroup, prelude::*};
use futures_util::{FutureExt, StreamExt};
use tracing::{error, info, warn};

use crate::{
    runtime,
    shutdown::{Control, ShutdownHandle},
    worker::panic_message,
};

type JobFut<'h> = Pin<Box<dyn Future<Output = ()> + 'h>>;

/// A started job, and where the application passed it to `Server::job`.
type Started<'h> = (JobFut<'h>, &'static Location<'static>);

#[doc(hidden)]
pub trait ServerJobs {
    fn is_empty(&self) -> bool;

    fn start<'h>(self, shutdown: &'h ShutdownHandle, jobs: &mut Vec<Started<'h>>)
    where
        Self: 'h;
}

impl ServerJobs for () {
    fn is_empty(&self) -> bool {
        true
    }

    fn start<'h>(self, _shutdown: &'h ShutdownHandle, _jobs: &mut Vec<Started<'h>>)
    where
        Self: 'h,
    {
    }
}

impl<B, J, K> ServerJobs for (B, Job<J, K>)
where
    B: ServerJobs,
    J: ServerJob<K>,
{
    fn is_empty(&self) -> bool {
        false
    }

    fn start<'h>(self, shutdown: &'h ShutdownHandle, jobs: &mut Vec<Started<'h>>)
    where
        Self: 'h,
    {
        let (before, Job(job, location, _)) = self;
        before.start(shutdown, jobs);
        jobs.push((job.start(shutdown), location));
    }
}

#[doc(hidden)]
pub struct Job<J, K>(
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
    message = "`{Self}` can't be used as a server job",
    label = "not a server job",
    note = "a server job is a future (`async {{ .. }}`), an async closure without arguments \
            (`async || {{ .. }}`), or one that takes the server's handle: \
            `async |shutdown: &ShutdownHandle| {{ .. }}`"
)]
pub trait ServerJob<K> {
    fn start<'h>(self, shutdown: &'h ShutdownHandle) -> JobFut<'h>
    where
        Self: 'h;
}

impl<F> ServerJob<FutureForm> for F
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

impl<F> ServerJob<NoArgsForm> for F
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

impl<F> ServerJob<HandleForm> for F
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

pub(crate) fn run(jobs: impl ServerJobs, control: &Arc<Control>, timeout: Duration) {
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
        for (job, location) in started {
            info!(target: "monet::server::job", at = %location, "server job started");
            let start = Instant::now();
            group.insert(async move {
                match AssertUnwindSafe(job).catch_unwind().await {
                    Ok(()) => info!(
                        target: "monet::server::job",
                        at = %location,
                        "server job finished in {:.1?}",
                        start.elapsed()
                    ),
                    Err(panic) => error!(
                        target: "monet::server::job",
                        at = %location,
                        "server job panicked: {}",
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
                target: "monet::server::job",
                "The shutdown timeout has passed: dropping {left} server job(s)"
            ),
            End::Forced => {
                warn!(target: "monet::server::job", "Stopping now: dropping {left} server job(s)")
            }
        }
    });
}
