//! A worker: the thread that serves connections and runs background jobs, with the states that
//! they borrow.

use std::{
    any::TypeId,
    cell::RefCell,
    convert::Infallible,
    future::Future,
    marker::PhantomData,
    net::TcpStream,
    panic::AssertUnwindSafe,
    pin::{Pin, pin},
    rc::Rc,
    sync::Arc,
    task::{Context, Poll, Waker},
};

use futures::{
    channel::oneshot,
    future::{Either, pending, poll_fn, select},
    stream::StreamExt,
};
use futures_concurrency::future::{FutureGroup, Race};
use futures_util::{FutureExt, Stream};
use hyper::{server::conn::http1, service::service_fn};
use tracing::{error, info, warn};

use crate::{
    acceptor,
    router::report_missing,
    runtime,
    server::IntoApp,
    shutdown::{Shutdown, ShutdownHandle},
    state::{StateMetadata, States},
};

/// A running job. It may borrow the worker's states.
pub(crate) type JobFut<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

/// A queued job. The worker loop calls it with the worker's states.
type Job = Box<dyn for<'a> FnOnce(&'a States) -> JobFut<'a>>;

/// The worker that runs the current request or job. Every worker has one as a state, so handlers,
/// middlewares and jobs can ask for `&Worker` and spawn background jobs on it.
pub struct Worker(Rc<Queue>);

/// The jobs spawned on a worker and not yet started, shared by its `Worker` and its loop.
#[derive(Default)]
pub(crate) struct Queue {
    jobs: RefCell<Vec<Job>>,
    waker: RefCell<Option<Waker>>,
    states: RefCell<Vec<(TypeId, &'static str)>>,
}

impl Worker {
    pub(crate) fn new() -> (Self, Rc<Queue>) {
        let queue = Rc::new(Queue::default());
        (Self(Rc::clone(&queue)), queue)
    }

    /// Runs a background job on this worker.
    ///
    /// A job is a future, or an async closure that borrows up to 16 of the worker's states. It runs
    /// on this worker's thread, so it needn't be `Send`. A job that panics is logged and dropped.
    ///
    /// ```ignore
    /// async fn refresh(_req: Request, worker: &Worker) -> &'static str {
    ///     worker.spawn(async |db: &Db, cache: &Cache| cache.reload(db).await);
    ///     "refreshing\n"
    /// }
    /// ```
    ///
    /// # Panics
    ///
    /// If the worker lacks one of the job's states.
    pub fn spawn<M>(&self, job_init: impl IntoJob<M>) {
        let PendingJob { run: job, needs } = job_init.into_job();

        // Checked here, so that a missing state panics in the caller, not in the worker loop.
        let provided = self.0.states.borrow();
        let missing: Vec<&str> = needs
            .iter()
            .filter(|need| !provided.iter().any(|(id, _)| *id == need.id))
            .map(|need| need.name)
            .collect();
        if !missing.is_empty() {
            let mut have: Vec<_> = provided.iter().map(|(_, name)| *name).collect();
            have.sort_unstable();
            panic!(
                "`spawn`: this worker has no state of type {}; it has: {}",
                missing.join(", "),
                have.join(", ")
            )
        }
        drop(provided);

        self.0.jobs.borrow_mut().push(job);
        let waker = self.0.waker.borrow().clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl Queue {
    /// Records the worker's state types, which `spawn` checks.
    pub(crate) fn set_states(&self, states: &States) {
        *self.states.borrow_mut() = states.provided();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.jobs.borrow().is_empty()
    }

    /// Starts the queued jobs, stores the loop's waker, and polls the running jobs. Ready when a
    /// job finishes.
    pub(crate) fn poll<'a>(
        &self,
        cx: &mut Context<'_>,
        states: &'a States,
        jobs: &mut FutureGroup<JobFut<'a>>,
    ) -> Poll<()> {
        // Remember the waker first: a job that queues another job while it runs must wake the loop.
        *self.waker.borrow_mut() = Some(cx.waker().clone());

        let queued = std::mem::take(&mut *self.jobs.borrow_mut());
        for make in queued {
            let job = make(states);
            jobs.insert(Box::pin(async move {
                // A panic in a job must not take down the worker, like a panic in a request.
                if AssertUnwindSafe(job).catch_unwind().await.is_err() {
                    tracing::error!("a background job panicked");
                }
            }));
        }

        if jobs.is_empty() {
            return Poll::Pending;
        }
        match Pin::new(jobs).poll_next(cx) {
            Poll::Ready(Some(())) => Poll::Ready(()),
            _ => Poll::Pending,
        }
    }
}

/// A queued job and the states it needs.
#[doc(hidden)]
pub struct PendingJob {
    run: Job,
    needs: Vec<StateMetadata>,
}

/// Marker: `async { .. }`.
#[doc(hidden)]
pub struct FutureJob;
/// Marker: `async || { .. }`.
#[doc(hidden)]
pub struct NoStatesJob;
/// Marker: `async |a: &A, ..| { .. }` with the states `T = (A, ..)`.
#[doc(hidden)]
pub struct StatesJob<T>(PhantomData<fn() -> T>);

/// Anything that can run as a background job. See [`Worker::spawn`].
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a background job",
    label = "not a job",
    note = "a job is a future (`async {{ .. }}`), or an async closure that takes up to 16 states, \
            each as `&T`, in any order: `async |db: &Db, cfg: &Config| {{ .. }}`",
    note = "a state parameter needs its type written out, like `|db: &Db|`"
)]
pub trait IntoJob<M>: 'static {
    fn into_job(self) -> PendingJob;
}

impl<F> IntoJob<FutureJob> for F
where
    F: Future<Output = ()> + 'static,
{
    fn into_job(self) -> PendingJob {
        PendingJob {
            run: Box::new(move |_states| Box::pin(self)),
            needs: Vec::new(),
        }
    }
}

impl<F> IntoJob<NoStatesJob> for F
where
    F: AsyncFnOnce() + 'static,
{
    fn into_job(self) -> PendingJob {
        PendingJob {
            run: Box::new(move |_states| Box::pin(async move { self().await })),
            needs: Vec::new(),
        }
    }
}

/// Implements [`IntoJob`] for async closures that take the states `A, ..`.
macro_rules! job_forms {
    ($($a:ident),+) => {
        impl<F, $($a),+> IntoJob<StatesJob<($($a,)+)>> for F
        where
            F: AsyncFnOnce($(&$a),+) + 'static,
            $($a: 'static,)+
        {
            fn into_job(self) -> PendingJob {
                PendingJob {
                    run: Box::new(move |states: &States| {
                        Box::pin(async move { self($(states.expect::<$a>()),+).await })
                    }),
                    needs: vec![$(StateMetadata::of::<$a>()),+],
                }
            }
        }
    };
}

job_forms!(S1);
job_forms!(S1, S2);
job_forms!(S1, S2, S3);
job_forms!(S1, S2, S3, S4);
job_forms!(S1, S2, S3, S4, S5);
job_forms!(S1, S2, S3, S4, S5, S6);
job_forms!(S1, S2, S3, S4, S5, S6, S7);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13);
job_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14);
job_forms!(
    S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15
);
job_forms!(
    S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16
);

enum Event {
    NewConnection(TcpStream),
    AcceptorStopped,
    RequestProcessed,
    BackgroundJobCompleted,
    Forced,
    DeadlinePassed,
}

/// Builds a worker's app with `init` and serves the connections from `inbox` until the server
/// stops. Sends on `ready` once the worker's startup checks pass.
pub fn run<R>(
    init: impl Future<Output = R>,
    mut inbox: acceptor::Inbox,
    ready: std::sync::mpsc::Sender<()>,
    shutdown: &Shutdown,
) where
    R: IntoApp,
{
    let app = async {
        // Runs inside the worker's runtime so per-core resources can be created here.
        let (router, mut states) = init.await.into_app();
        if !states.contains::<ShutdownHandle>() {
            states = states.add(ShutdownHandle(Arc::clone(&shutdown.control)));
        }
        let (worker, queue) = Worker::new();
        let states = states.add(worker);

        // Fail before serving, with a list of everything that the handlers and middlewares need
        // but the states lack.
        let problems = router.missing(&states);
        if !problems.is_empty() {
            panic!("{}", report_missing(problems, &states));
        }

        // Owned by the worker for its whole life. Requests and background jobs both borrow them.
        // The groups below are declared after them, so they are dropped before them.
        queue.set_states(&states);

        let mut jobs: FutureGroup<JobFut<'_>> = FutureGroup::new();
        let mut inflight_requests = FutureGroup::new();

        let (drain_tx, drain_rx) = oneshot::channel::<()>();
        let mut drain_tx = Some(drain_tx);
        let drain = drain_rx.shared();
        let mut deadline: Option<Pin<Box<dyn Future<Output = ()>>>> = None;
        let mut forced = pin!(shutdown.control.forced.wait());

        // Tell the acceptor that this worker is ready. A worker that fails the checks above panics
        // before it gets here, and its sender is dropped without sending anything.
        let _ = ready.send(());
        // Drop the sender now rather than at the end of the serving loop. If one worker fails to
        // start while this one keeps its sender, the channel never disconnects. The acceptor would
        // then wait forever for the missing worker, and this worker would wait forever for
        // connections.
        drop(ready);

        loop {
            let draining = deadline.is_some();
            if draining && inflight_requests.is_empty() && jobs.is_empty() && queue.is_empty() {
                break;
            }

            let accept_fut = async {
                // A closed inbox would yield `None` again at once.
                if draining {
                    return pending().await;
                }
                match inbox.next().await {
                    Some(stream) => Event::NewConnection(stream),
                    None => Event::AcceptorStopped,
                }
            };

            let requests_fut = async {
                if !inflight_requests.is_empty() {
                    inflight_requests.next().await;
                    Event::RequestProcessed
                } else {
                    pending().await
                }
            };

            let bg_jobs_fut = async {
                poll_fn(|cx| queue.poll(cx, &states, &mut jobs)).await;
                Event::BackgroundJobCompleted
            };

            let stop_fut = async {
                let forced = forced.as_mut().map(|_| Event::Forced);
                match deadline.as_mut() {
                    Some(deadline) => {
                        let passed = deadline.as_mut().map(|_| Event::DeadlinePassed);
                        (forced, passed).race().await
                    }
                    None => forced.await,
                }
            };

            match (accept_fut, requests_fut, bg_jobs_fut, stop_fut)
                .race()
                .await
            {
                Event::NewConnection(stream) => {
                    let io = match runtime::connection(stream) {
                        Ok(io) => io,
                        Err(e) => {
                            error!("cannot use an accepted connection: {e}");
                            continue;
                        }
                    };
                    let drain = drain.clone();
                    let service = async {
                        let conn = http1::Builder::new()
                            .keep_alive(true)
                            .serve_connection(
                                io,
                                service_fn(async |req| {
                                    router
                                        .dispatch(&states, req.into())
                                        .map(Ok::<_, Infallible>)
                                        .await
                                }),
                            )
                            .with_upgrades();
                        let conn = pin!(conn);
                        match select(conn, drain).await {
                            Either::Left((result, _)) => result,
                            Either::Right((_, mut conn)) => {
                                conn.as_mut().graceful_shutdown();
                                conn.await
                            }
                        }
                    };
                    inflight_requests.insert(AssertUnwindSafe(service).catch_unwind());
                }
                Event::AcceptorStopped => {
                    info!(
                        "Draining {} connection(s) and {} job(s)",
                        inflight_requests.len(),
                        jobs.len()
                    );
                    if let Some(drain_tx) = drain_tx.take() {
                        let _ = drain_tx.send(());
                    }
                    deadline = Some(Box::pin(runtime::sleep(shutdown.timeout)));
                }
                Event::RequestProcessed => (),
                Event::BackgroundJobCompleted => (),
                Event::Forced => {
                    if !inflight_requests.is_empty() || !jobs.is_empty() {
                        warn!(
                            "Stopping now: dropping {} connection(s) and {} job(s)",
                            inflight_requests.len(),
                            jobs.len()
                        );
                    }
                    break;
                }
                Event::DeadlinePassed => {
                    warn!(
                        "The shutdown timeout has passed: dropping {} connection(s) and {} job(s)",
                        inflight_requests.len(),
                        jobs.len()
                    );
                    break;
                }
            }
        }
    };

    runtime::block_on(app);
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering::SeqCst},
        },
        task::Wake,
    };

    use futures::future::poll_fn;

    use super::*;

    struct Counter(Cell<u32>);
    struct Label(&'static str);

    /// Adds a `Worker` to `states`, as the server does.
    fn worker_with(states: States) -> (States, Rc<Queue>) {
        let (worker, queue) = Worker::new();
        let states = states.add(worker);
        queue.set_states(&states);
        (states, queue)
    }

    #[test]
    fn job_borrows_the_state_and_can_queue_another_job() {
        crate::runtime::block_on(async {
            let (states, queue) = worker_with(States::new().add(Counter(Cell::new(0))));
            let worker = states.expect::<Worker>();
            let who = String::from("alice");

            worker.spawn(async move |counter: &Counter, worker: &Worker| {
                assert_eq!(who, "alice"); // the job owns what it captured
                counter.0.set(counter.0.get() + 1);

                worker.spawn(async |counter: &Counter| counter.0.set(counter.0.get() + 10));
            });

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| queue.poll(cx, &states, &mut jobs)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 11);
        });
    }

    #[test]
    fn a_job_can_use_any_of_the_states() {
        crate::runtime::block_on(async {
            let (states, queue) =
                worker_with(States::new().add(Counter(Cell::new(0))).add(Label("monet")));
            let worker = states.expect::<Worker>();

            // Two jobs, each for a different state of the same worker.
            worker.spawn(async |label: &Label| assert_eq!(label.0, "monet"));
            worker.spawn(async |counter: &Counter| counter.0.set(5));

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| queue.poll(cx, &states, &mut jobs)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 5);
        });
    }

    #[test]
    fn queueing_a_job_wakes_the_loop() {
        struct CountWakes(AtomicUsize);
        impl Wake for CountWakes {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, SeqCst);
            }
        }

        let (states, queue) = worker_with(States::new().add(Counter(Cell::new(0))));
        let worker = states.expect::<Worker>();
        let wakes = Arc::new(CountWakes(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wakes));
        let mut jobs = FutureGroup::new();

        // No job yet: pending, and the loop's waker is remembered.
        let polled = queue.poll(&mut Context::from_waker(&waker), &states, &mut jobs);
        assert!(polled.is_pending());
        assert_eq!(wakes.0.load(SeqCst), 0);

        worker.spawn(async {});
        assert_eq!(wakes.0.load(SeqCst), 1);
    }

    #[test]
    fn a_panicking_job_is_dropped_and_does_not_stop_the_loop() {
        crate::runtime::block_on(async {
            let (states, queue) = worker_with(States::new().add(Counter(Cell::new(0))));
            let worker = states.expect::<Worker>();

            worker.spawn(async |_: &Counter| panic!("boom, on purpose"));
            worker.spawn(async |counter: &Counter| counter.0.set(7));

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| queue.poll(cx, &states, &mut jobs)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 7);
        });
    }

    #[test]
    #[should_panic(expected = "has no state of type")]
    fn a_job_panics_for_a_missing_state() {
        let (states, _queue) = worker_with(States::new().add(Counter(Cell::new(0))));
        let worker = states.expect::<Worker>();
        worker.spawn(async |_: &Label| {});
    }

    #[test]
    fn the_panic_for_missing_states_lists_all_of_them() {
        struct First;
        struct Second;
        let (states, _queue) = worker_with(States::new().add(Counter(Cell::new(0))));
        let worker = states.expect::<Worker>();

        let panic = std::panic::catch_unwind(AssertUnwindSafe(|| {
            worker.spawn(async |_: &Counter, _: &First, _: &Second| {});
        }))
        .unwrap_err();
        let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();

        assert!(
            message.contains("First") && message.contains("Second"),
            "{message}"
        );
        assert!(
            message.contains("it has:") && message.contains("Counter"),
            "{message}"
        );
    }

    struct Third(Cell<u32>);
    struct Fourth(Cell<u32>);

    #[test]
    fn jobs_take_none_to_four_states_and_overlap_on_the_same_state() {
        crate::runtime::block_on(async {
            let (states, queue) = worker_with(
                States::new()
                    .add(Counter(Cell::new(0)))
                    .add(Label("monet"))
                    .add(Third(Cell::new(0)))
                    .add(Fourth(Cell::new(0))),
            );
            let worker = states.expect::<Worker>();

            worker.spawn(async {}); // a plain future
            worker.spawn(async || {}); // a closure without states
            worker.spawn(async |c: &Counter| c.0.set(c.0.get() + 1)); // one state
            // Two jobs that both wait while they hold `Label`, so they overlap on it.
            worker.spawn(async |c: &Counter, l: &Label| {
                crate::rt::time::sleep(std::time::Duration::from_millis(2)).await;
                c.0.set(c.0.get() + l.0.len() as u32);
            });
            worker.spawn(async |l: &Label, t: &Third| {
                crate::rt::time::sleep(std::time::Duration::from_millis(2)).await;
                t.0.set(l.0.len() as u32);
            });
            // Three and four states. Each job writes to its own place, so the order does not matter.
            worker.spawn(async |l: &Label, t: &Third, f: &Fourth| {
                let _ = t; // taken, but not used
                f.0.set(l.0.len() as u32 + 7);
            });
            worker.spawn(async |c: &Counter, l: &Label, t: &Third, f: &Fourth| {
                let _ = (l, t, f); // taken, but not used
                c.0.set(c.0.get() + 100);
            });

            let mut jobs = FutureGroup::new();
            for _ in 0..7 {
                // one wait for each of the 7 jobs
                poll_fn(|cx| queue.poll(cx, &states, &mut jobs)).await;
            }

            // 1 (one state) + 5 (two states) + 100 (four states), in any order.
            assert_eq!(states.expect::<Counter>().0.get(), 106);
            assert_eq!(states.expect::<Third>().0.get(), 5);
            assert_eq!(states.expect::<Fourth>().0.get(), 12);
        });
    }

    macro_rules! sixteen {
        ($($name:ident),+) => { $(struct $name(Cell<u32>);)+ };
    }
    sixteen!(
        S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16
    );

    #[test]
    fn a_job_can_take_sixteen_states_in_any_order() {
        crate::runtime::block_on(async {
            let (states, queue) = worker_with(
                States::new()
                    .add(S1(Cell::new(0)))
                    .add(S2(Cell::new(0)))
                    .add(S3(Cell::new(0)))
                    .add(S4(Cell::new(0)))
                    .add(S5(Cell::new(0)))
                    .add(S6(Cell::new(0)))
                    .add(S7(Cell::new(0)))
                    .add(S8(Cell::new(0)))
                    .add(S9(Cell::new(0)))
                    .add(S10(Cell::new(0)))
                    .add(S11(Cell::new(0)))
                    .add(S12(Cell::new(0)))
                    .add(S13(Cell::new(0)))
                    .add(S14(Cell::new(0)))
                    .add(S15(Cell::new(0)))
                    .add(S16(Cell::new(0))),
            );
            let worker = states.expect::<Worker>();

            // The states are listed from the last to the first.
            worker.spawn(
                async |s16: &S16,
                       s15: &S15,
                       s14: &S14,
                       s13: &S13,
                       s12: &S12,
                       s11: &S11,
                       s10: &S10,
                       s9: &S9,
                       s8: &S8,
                       s7: &S7,
                       s6: &S6,
                       s5: &S5,
                       s4: &S4,
                       s3: &S3,
                       s2: &S2,
                       s1: &S1| {
                    s1.0.set(1);
                    s16.0.set(16);
                    let _ = (s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12, s13, s14, s15);
                },
            );

            let mut jobs = FutureGroup::new();
            poll_fn(|cx| queue.poll(cx, &states, &mut jobs)).await;

            assert_eq!(states.expect::<S1>().0.get(), 1);
            assert_eq!(states.expect::<S16>().0.get(), 16);
        });
    }
}
