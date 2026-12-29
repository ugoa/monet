use std::{
    any::TypeId,
    cell::RefCell,
    future::Future,
    marker::PhantomData,
    panic::{AssertUnwindSafe, Location},
    pin::Pin,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    task::{Context, Poll, Waker},
    time::Instant,
};

use futures::{FutureExt, Stream, future::LocalBoxFuture};
use futures_concurrency::future::FutureGroup;
use tracing::{error, info};

use super::panic_message;
use crate::state::{State, StateType};

/// Numbers the background tasks of all workers, so that the log lines of one task can be matched.
static NEXT_TASK_ID: AtomicU64 = AtomicU64::new(1);

type Task = Box<dyn for<'a> FnOnce(&'a State) -> LocalBoxFuture<'a, ()>>;

pub struct Worker(pub(crate) Rc<TaskQueue>);

#[derive(Default)]
pub struct TaskQueue {
    tasks: RefCell<Vec<(Task, &'static Location<'static>)>>,
    waker: RefCell<Option<Waker>>,
    state: RefCell<Vec<(TypeId, &'static str)>>,
}

impl Worker {
    pub(crate) fn new() -> (Self, Rc<TaskQueue>) {
        let queue = Rc::new(TaskQueue::default());
        (Self(Rc::clone(&queue)), queue)
    }

    #[track_caller]
    pub fn spawn<M>(&self, task: impl IntoWorkerTask<M>) {
        let PendingTask { run, needs } = task.into_task();
        self.0.check_state("spawn", &needs);

        self.0.tasks.borrow_mut().push((run, Location::caller()));
        let waker = self.0.waker.borrow().clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl TaskQueue {
    pub(crate) fn set_state(&self, state: &State) {
        *self.state.borrow_mut() = state.provided();
    }

    pub(crate) fn check_state(&self, caller: &str, needs: &[StateType]) {
        let provided = self.state.borrow();
        let missing: Vec<&str> = needs
            .iter()
            .filter(|need| need.id != TypeId::of::<State>())
            .filter(|need| !provided.iter().any(|(id, _)| *id == need.id))
            .map(|need| need.name)
            .collect();
        if !missing.is_empty() {
            let mut have: Vec<_> = provided.iter().map(|(_, name)| *name).collect();
            have.sort_unstable();
            panic!(
                "`{caller}`: this worker has no state of type {}; it has: {}",
                missing.join(", "),
                have.join(", ")
            )
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tasks.borrow().is_empty()
    }

    pub(crate) fn poll<'a>(
        &self,
        cx: &mut Context<'_>,
        state: &'a State,
        tasks: &mut FutureGroup<LocalBoxFuture<'a, ()>>,
    ) -> Poll<()> {
        *self.waker.borrow_mut() = Some(cx.waker().clone());

        let queued = std::mem::take(&mut *self.tasks.borrow_mut());
        for (make, location) in queued {
            let task = make(state);
            let id = NEXT_TASK_ID.fetch_add(1, Ordering::Relaxed);
            info!(target: "monet::worker::task", at = %location, "task {id} started");
            let start = Instant::now();
            tasks.insert(Box::pin(async move {
                match AssertUnwindSafe(task).catch_unwind().await {
                    Ok(()) => info!(
                        target: "monet::worker::task",
                        at = %location,
                        "task {id} finished in {:.1?}",
                        start.elapsed()
                    ),
                    Err(panic) => error!(
                        target: "monet::worker::task",
                        at = %location,
                        "task {id} panicked: {}",
                        panic_message(&*panic)
                    ),
                }
            }));
        }

        if tasks.is_empty() {
            return Poll::Pending;
        }
        match Pin::new(tasks).poll_next(cx) {
            Poll::Ready(Some(())) => Poll::Ready(()),
            _ => Poll::Pending,
        }
    }
}

#[doc(hidden)]
pub struct PendingTask {
    run: Task,
    needs: Vec<StateType>,
}

#[doc(hidden)]
pub struct FutureMarker;
#[doc(hidden)]
pub struct NoStateMarker;
#[doc(hidden)]
pub struct StateMarker<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a background task",
    label = "not a task",
    note = "a task is a future (`async {{ .. }}`), or an async closure that takes up to 12 states, \
            each as `&T`, in any order: `async |db: &Db, cfg: &Config| {{ .. }}`",
    note = "a state parameter needs its type written out, like `|db: &Db|`"
)]
pub trait IntoWorkerTask<M>: 'static {
    fn into_task(self) -> PendingTask;
}

impl<F> IntoWorkerTask<FutureMarker> for F
where
    F: Future<Output = ()> + 'static,
{
    fn into_task(self) -> PendingTask {
        PendingTask {
            run: Box::new(move |_state| Box::pin(self)),
            needs: Vec::new(),
        }
    }
}

impl<F> IntoWorkerTask<NoStateMarker> for F
where
    F: AsyncFnOnce() + 'static,
{
    fn into_task(self) -> PendingTask {
        PendingTask {
            run: Box::new(move |_state| Box::pin(async move { self().await })),
            needs: Vec::new(),
        }
    }
}

macro_rules! impl_task {
    ($($a:ident),+) => {
        impl<F, $($a),+> IntoWorkerTask<StateMarker<($($a,)+)>> for F
        where
            F: AsyncFnOnce($(&$a),+) + 'static,
            $($a: 'static,)+
        {
            fn into_task(self) -> PendingTask {
                PendingTask {
                    run: Box::new(move |state: &State| {
                        Box::pin(async move { self($(state.expect::<$a>()),+).await })
                    }),
                    needs: vec![$(StateType::of::<$a>()),+],
                }
            }
        }
    };
}

all_states!(impl_task);

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering::SeqCst},
        },
        task::Wake,
    };

    use super::*;

    #[test]
    fn queueing_a_task_wakes_the_loop() {
        struct CountWakes(AtomicUsize);
        impl Wake for CountWakes {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, SeqCst);
            }
        }

        let (worker, queue) = Worker::new();
        let state = State::new();
        let wakes = Arc::new(CountWakes(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wakes));
        let mut tasks = FutureGroup::new();

        let polled = queue.poll(&mut Context::from_waker(&waker), &state, &mut tasks);
        assert!(polled.is_pending());
        assert_eq!(wakes.0.load(SeqCst), 0);

        worker.spawn(async {});
        assert_eq!(wakes.0.load(SeqCst), 1);
    }
}

