//! Background jobs.

use std::{
    any::TypeId,
    cell::{Cell, RefCell},
    future::Future,
    marker::PhantomData,
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use futures_concurrency::future::FutureGroup;
use futures_util::{FutureExt, Stream};

use crate::state::{StateMetadata, States};

/// A running job. It may borrow the worker's states.
pub(crate) type JobFut<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

/// A queued job. The worker loop calls it with the worker's states.
type Job = Box<dyn for<'a> FnOnce(&'a States) -> JobFut<'a>>;

thread_local! {
    /// Jobs queued by `spawn`, not yet taken by the worker loop.
    static JOB_QUEUE: RefCell<Vec<Job>> = const { RefCell::new(Vec::new()) };

    /// Wakes the worker loop when a job is queued.
    static JOB_WAKER: RefCell<Option<Waker>> = const { RefCell::new(None) };

    /// State types of the current worker; `None` off a worker thread.
    static WORKER_STATES: RefCell<Option<Vec<(TypeId, &'static str)>>> = const { RefCell::new(None) };

    /// Whether this worker's factory is running. `spawn` is not allowed then.
    static IN_FACTORY: Cell<bool> = const { Cell::new(false) };

    /// States needed by the startup jobs queued during the factory.
    static STARTUP_NEEDS: RefCell<Vec<StateMetadata>> = const { RefCell::new(Vec::new()) };
}

/// Records the worker's state types, which `spawn` checks.
pub(crate) fn set_worker_states(states: &States) {
    WORKER_STATES.with(|worker| *worker.borrow_mut() = Some(states.provided()));
}

/// Marks the start of the worker's factory.
pub(crate) fn begin_factory() {
    IN_FACTORY.with(|flag| flag.set(true));
    STARTUP_NEEDS.with(|needs| needs.borrow_mut().clear());
}

/// Marks the end of the factory. Returns the startup jobs' missing states as (job, state).
pub(crate) fn end_factory(states: &States) -> Vec<(String, &'static str)> {
    IN_FACTORY.with(|flag| flag.set(false));
    STARTUP_NEEDS
        .with(|needs| std::mem::take(&mut *needs.borrow_mut()))
        .into_iter()
        .filter(|need| !states.contains_id(need.id))
        .map(|need| ("a startup job of the server".to_string(), need.name))
        .collect()
}

/// Whether this worker has jobs that were spawned but have not started yet.
pub(crate) fn has_queued_jobs() -> bool {
    JOB_QUEUE.with(|queue| !queue.borrow().is_empty())
}

fn queue_job(job: Job) {
    JOB_QUEUE.with(|queue| queue.borrow_mut().push(job));

    let waker = JOB_WAKER.with(|waker| waker.borrow().clone());
    if let Some(waker) = waker {
        waker.wake();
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

/// Anything that can run as a background job. See [`spawn`].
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

/// Runs a background job on the current worker.
///
/// A job is a future, or an async closure that borrows up to 16 of the worker's states.
///
/// ```ignore
/// monet::spawn(async { /* no states */ });
/// monet::spawn(async |db: &Db, cfg: &Config| db.save(&cfg.table).await);
/// ```
///
/// The job runs on the same thread, so it needn't be `Send`. A job that panics is logged and
/// dropped. To start a job when the server starts, use [`Server::spawn`](crate::Server::spawn).
///
/// # Panics
///
/// - In the server factory.
/// - If the job takes states and this is not a worker thread, or the worker lacks one of them.
pub fn spawn<M>(job: impl IntoJob<M>) {
    if IN_FACTORY.with(Cell::get) {
        panic!(
            "`monet::spawn` can't be called in the server factory: declare a job that starts \
             with the server with `Server::spawn`"
        );
    }
    spawn_pending(job.into_job());
}

/// Queues a converted job.
fn spawn_pending(job: PendingJob) {
    let PendingJob { run, needs } = job;

    // Checked here, in the caller, so that a missing state panics in the handler, not in the loop.
    if !needs.is_empty() {
        let checked = WORKER_STATES.with(|worker| match worker.borrow().as_ref() {
            None => false,
            Some(provided) => {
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
                true
            }
        });

        if !checked {
            if IN_FACTORY.with(Cell::get) {
                // The worker's states do not exist yet. The job is queued, and the server checks
                // what it needs when the factory returns, before it serves.
                STARTUP_NEEDS.with(|startup| startup.borrow_mut().extend(needs));
            } else {
                panic!("`spawn` with states must be called on a monet worker thread");
            }
        }
    }

    queue_job(run);
}

/// Takes newly queued jobs, stores the loop's waker, and polls the running jobs. Ready when a job
/// finishes.
pub(crate) fn poll_jobs<'a>(
    cx: &mut Context<'_>,
    states: &'a States,
    jobs: &mut FutureGroup<JobFut<'a>>,
) -> Poll<()> {
    // Remember the waker first: a job that queues another job while it runs must wake the loop.
    JOB_WAKER.with(|waker| *waker.borrow_mut() = Some(cx.waker().clone()));

    for make in JOB_QUEUE.with(|queue| std::mem::take(&mut *queue.borrow_mut())) {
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

/// A startup job, run by the first worker that takes it.
pub(crate) type StartupJob = Arc<Mutex<Option<Box<dyn FnOnce() -> PendingJob + Send>>>>;

pub(crate) fn one_worker_job<M>(job: impl IntoJob<M> + Send) -> StartupJob {
    Arc::new(Mutex::new(Some(Box::new(move || job.into_job()))))
}

/// Queues the server's startup jobs on this worker. Runs during the factory, so the jobs' needs are
/// checked when it returns.
pub(crate) fn queue_startup_jobs(one_worker: &[StartupJob]) {
    for slot in one_worker {
        let make = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(make) = make {
            spawn_pending(make());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::atomic::{AtomicUsize, Ordering::SeqCst},
        task::Wake,
    };

    use futures::future::poll_fn;

    use super::*;

    struct Counter(Cell<u32>);
    struct Label(&'static str);

    // Each test runs on its own thread, so the thread-locals are not shared between tests.
    fn become_worker(states: &States) {
        WORKER_STATES.with(|worker| *worker.borrow_mut() = Some(states.provided()));
    }

    #[test]
    fn job_borrows_the_state_and_can_queue_another_job() {
        crate::runtime::block_on(async {
            let states = States::new().add(Counter(Cell::new(0)));
            become_worker(&states);
            let who = String::from("alice");

            spawn(async move |counter: &Counter| {
                assert_eq!(who, "alice"); // the job owns what it captured
                counter.0.set(counter.0.get() + 1);

                spawn(async |counter: &Counter| counter.0.set(counter.0.get() + 10));
            });

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 11);
        });
    }

    #[test]
    fn a_job_can_use_any_of_the_states() {
        crate::runtime::block_on(async {
            let states = States::new().add(Counter(Cell::new(0))).add(Label("monet"));
            become_worker(&states);

            // Two jobs, each for a different state of the same worker.
            spawn(async |label: &Label| assert_eq!(label.0, "monet"));
            spawn(async |counter: &Counter| counter.0.set(5));

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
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

        let states = States::new().add(Counter(Cell::new(0)));
        become_worker(&states);
        let wakes = Arc::new(CountWakes(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wakes));
        let mut jobs = FutureGroup::new();

        // No job yet: pending, and the loop's waker is remembered.
        let polled = poll_jobs(&mut Context::from_waker(&waker), &states, &mut jobs);
        assert!(polled.is_pending());
        assert_eq!(wakes.0.load(SeqCst), 0);

        spawn(async {});
        assert_eq!(wakes.0.load(SeqCst), 1);
    }

    #[test]
    fn a_panicking_job_is_dropped_and_does_not_stop_the_loop() {
        crate::runtime::block_on(async {
            let states = States::new().add(Counter(Cell::new(0)));
            become_worker(&states);

            spawn(async |_: &Counter| panic!("boom, on purpose"));
            spawn(async |counter: &Counter| counter.0.set(7));

            let mut jobs = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 7);
        });
    }

    #[test]
    #[should_panic(expected = "monet worker thread")]
    fn a_job_with_states_panics_off_a_worker_thread() {
        spawn(async |_: &Counter| {});
    }

    #[test]
    fn a_plain_future_can_be_spawned_anywhere() {
        // No worker, and no state needed: this only queues the job.
        spawn(async {});
        spawn(async || {});
    }

    #[test]
    #[should_panic(expected = "has no state of type")]
    fn a_job_panics_for_a_missing_state() {
        become_worker(&States::new().add(Counter(Cell::new(0))));
        spawn(async |_: &Label| {});
    }

    #[test]
    fn the_panic_for_missing_states_lists_all_of_them() {
        struct First;
        struct Second;
        become_worker(&States::new().add(Counter(Cell::new(0))));

        let panic = std::panic::catch_unwind(|| {
            spawn(async |_: &Counter, _: &First, _: &Second| {});
        })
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

    #[test]
    #[should_panic(expected = "can't be called in the server factory")]
    fn spawn_is_not_allowed_in_the_server_factory() {
        begin_factory();
        spawn(async {}); // even a plain future
    }

    #[test]
    #[should_panic(expected = "`Server::spawn`")]
    fn the_message_points_to_the_server_methods() {
        begin_factory();
        spawn(async |_: &Counter| {}); // a job with states
    }

    #[test]
    fn spawn_is_allowed_again_when_the_factory_returns() {
        begin_factory();
        end_factory(&States::new());
        spawn(async {}); // no panic: the factory phase is over
    }

    #[test]
    #[should_panic(expected = "monet worker thread")]
    fn the_factory_phase_ends_when_the_factory_returns() {
        begin_factory();
        end_factory(&States::new());
        // Not in the factory any more, and not a worker with states: this is an error again.
        spawn(async |_: &Counter| {});
    }

    #[test]
    fn a_server_job_runs_on_one_worker_only() {
        let runs = Arc::new(AtomicUsize::new(0));

        // Registered once, like `Server::spawn` does.
        let one_worker = vec![one_worker_job({
            let runs = Arc::clone(&runs);
            async move |_: &Counter| {
                runs.fetch_add(1, SeqCst);
            }
        })];

        crate::runtime::block_on(async {
            // Three "workers", one after the other, on this thread. Each runs its factory phase.
            for worker in 0..3 {
                begin_factory();
                queue_startup_jobs(&one_worker);
                let states = States::new().add(Counter(Cell::new(0)));
                assert!(end_factory(&states).is_empty());
                become_worker(&states);

                // Only the first worker has a job to run.
                if worker == 0 {
                    let mut jobs = FutureGroup::new();
                    poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
                }
            }
        });

        assert_eq!(runs.load(SeqCst), 1); // once for the whole process
    }

    #[test]
    fn a_server_job_with_a_missing_state_is_reported_when_the_factory_returns() {
        begin_factory();
        queue_startup_jobs(&[one_worker_job(async |_: &Counter, _: &Third| {})]);
        let problems = end_factory(&States::new().add(Counter(Cell::new(0))));

        assert_eq!(problems.len(), 1);
        assert!(problems.iter().any(|(_, state)| state.contains("Third")));
    }

    struct Third(Cell<u32>);
    struct Fourth(Cell<u32>);

    #[test]
    fn jobs_take_none_to_four_states_and_overlap_on_the_same_state() {
        crate::runtime::block_on(async {
            let states = States::new()
                .add(Counter(Cell::new(0)))
                .add(Label("monet"))
                .add(Third(Cell::new(0)))
                .add(Fourth(Cell::new(0)));
            become_worker(&states);

            spawn(async {}); // a plain future
            spawn(async || {}); // a closure without states
            spawn(async |c: &Counter| c.0.set(c.0.get() + 1)); // one state
            // Two jobs that both wait while they hold `Label`, so they overlap on it.
            spawn(async |c: &Counter, l: &Label| {
                crate::rt::time::sleep(std::time::Duration::from_millis(2)).await;
                c.0.set(c.0.get() + l.0.len() as u32);
            });
            spawn(async |l: &Label, t: &Third| {
                crate::rt::time::sleep(std::time::Duration::from_millis(2)).await;
                t.0.set(l.0.len() as u32);
            });
            // Three and four states. Each job writes to its own place, so the order does not matter.
            spawn(async |l: &Label, t: &Third, f: &Fourth| {
                let _ = t; // taken, but not used
                f.0.set(l.0.len() as u32 + 7);
            });
            spawn(async |c: &Counter, l: &Label, t: &Third, f: &Fourth| {
                let _ = (l, t, f); // taken, but not used
                c.0.set(c.0.get() + 100);
            });

            let mut jobs = FutureGroup::new();
            for _ in 0..7 {
                // one wait for each of the 7 jobs
                poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;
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
            let states = States::new()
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
                .add(S16(Cell::new(0)));
            become_worker(&states);

            // The states are listed from the last to the first.
            spawn(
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
            poll_fn(|cx| poll_jobs(cx, &states, &mut jobs)).await;

            assert_eq!(states.expect::<S1>().0.get(), 1);
            assert_eq!(states.expect::<S16>().0.get(), 16);
        });
    }
}
