//! The tasks of an HTTP/2 connection.
//!
//! hyper's HTTP/2 server runs each request of a connection as a task of its own, which it hands
//! to an executor. monet's handlers aren't `Send` and borrow the worker's router and states, so
//! they can't go to a runtime's spawner. The connection runs them itself instead: [`Tasks`]
//! collects them, and [`Tasks::run`] polls them together with the connection.
//!
//! Each request in flight is a task, so the tasks also tell when a connection is idle, which
//! [`Tasks::idle_for`] waits for.

use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    pin::{Pin, pin},
    rc::Rc,
    task::{Poll, Waker},
    time::{Duration, Instant},
};

use futures::stream::StreamExt;
use futures_concurrency::future::FutureGroup;

type Task<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

/// The executor of one HTTP/2 connection, whose tasks may borrow for `'a`.
#[derive(Clone, Default)]
pub(crate) struct Tasks<'a>(Rc<RefCell<Spawned<'a>>>);

struct Spawned<'a> {
    /// The tasks that hyper spawned since `run` last took them.
    new: Vec<Task<'a>>,
    /// Wakes `run` to pick up a new task.
    waker: Option<Waker>,
    /// Since when no task has been running, or `None` while one is.
    idle_since: Option<Instant>,
}

impl Default for Spawned<'_> {
    fn default() -> Self {
        Self {
            new: Vec::new(),
            waker: None,
            idle_since: Some(Instant::now()),
        }
    }
}

impl<'a, F> hyper::rt::Executor<F> for Tasks<'a>
where
    F: Future<Output = ()> + 'a,
{
    fn execute(&self, task: F) {
        let mut spawned = self.0.borrow_mut();
        spawned.new.push(Box::pin(task));
        if let Some(waker) = spawned.waker.take() {
            waker.wake();
        }
    }
}

impl<'a> Tasks<'a> {
    /// Runs `connection` and the tasks that it spawns, until the connection and all of its tasks
    /// have finished, so that a draining worker waits for the requests in flight.
    pub(crate) async fn run<T>(&self, connection: impl Future<Output = T>) -> T {
        let mut connection = pin!(connection);
        let mut output = None;
        let mut running = FutureGroup::new();
        poll_fn(|cx| {
            loop {
                {
                    let mut spawned = self.0.borrow_mut();
                    running.extend(spawned.new.drain(..));
                    spawned.waker = Some(cx.waker().clone());
                }
                if output.is_none()
                    && let Poll::Ready(out) = connection.as_mut().poll(cx)
                {
                    output = Some(out);
                }
                while let Poll::Ready(Some(())) = running.poll_next_unpin(cx) {}
                let mut spawned = self.0.borrow_mut();
                // A task may have spawned another one while it ran, which needs a first poll.
                if spawned.new.is_empty() {
                    match (running.is_empty(), spawned.idle_since) {
                        (true, None) => spawned.idle_since = Some(Instant::now()),
                        (false, Some(_)) => spawned.idle_since = None,
                        _ => (),
                    }
                    break;
                }
            }
            match output.take() {
                Some(out) if running.is_empty() => Poll::Ready(out),
                out => {
                    output = out;
                    Poll::Pending
                }
            }
        })
        .await
    }

    /// Resolves once no task has been running for `limit`: the connection has had no request in
    /// flight for that long. It checks again after each wait, so a request that comes and goes
    /// in between starts the time anew.
    pub(crate) async fn idle_for(&self, limit: Duration) {
        loop {
            let idle_since = self.0.borrow().idle_since;
            let wait = match idle_since {
                Some(since) => match limit.checked_sub(since.elapsed()) {
                    Some(rest) if !rest.is_zero() => rest,
                    _ => return,
                },
                None => limit,
            };
            crate::runtime::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use hyper::rt::Executor;

    use super::*;

    #[test]
    fn run_waits_for_the_tasks_that_outlive_the_connection() {
        crate::runtime::block_on(async {
            let done = Cell::new(false);
            let (open, opened) = futures::channel::oneshot::channel::<()>();
            let tasks = Tasks::default();
            let connection = async {
                tasks.execute(async {
                    let _ = opened.await;
                    done.set(true);
                });
                "closed"
            };
            let run = async { (tasks.run(connection).await, done.get()) };
            // Opens the task's way out only after `run` has had a few chances to return.
            let open_later = async {
                for _ in 0..3 {
                    futures_lite::future::yield_now().await;
                }
                open.send(()).unwrap();
            };
            let ((closed, done_by_then), ()) = futures::join!(run, open_later);
            assert_eq!(closed, "closed");
            assert!(done_by_then);
        });
    }

    #[test]
    fn a_connection_is_idle_only_while_no_task_runs() {
        crate::runtime::block_on(async {
            let limit = Duration::from_millis(50);
            let tasks = Tasks::default();
            let (open, opened) = futures::channel::oneshot::channel::<()>();
            let busy = async {
                tasks.execute(async {
                    let _ = opened.await;
                });
                // A task runs for longer than the limit, so the connection isn't idle yet.
                crate::runtime::sleep(limit * 3).await;
                open.send(()).unwrap();
                std::future::pending::<()>().await
            };
            let start = Instant::now();
            let run = async {
                tasks.run(busy).await;
                false
            };
            let idle = async {
                tasks.idle_for(limit).await;
                true
            };
            use futures_concurrency::future::Race;
            assert!(
                (run, idle).race().await,
                "the connection should become idle"
            );
            // Idle only from when the task finished, three limits in, and then for one limit.
            assert!(start.elapsed() >= limit * 4, "{:?}", start.elapsed());
        });
    }

    #[test]
    fn a_task_spawned_by_a_task_runs_too() {
        crate::runtime::block_on(async {
            let tasks = Tasks::default();
            let done = Rc::new(Cell::new(false));
            let (inner, flag) = (tasks.clone(), Rc::clone(&done));
            tasks.execute(async move {
                inner.execute(async move { flag.set(true) });
            });
            tasks.run(async {}).await;
            assert!(done.get());
        });
    }
}
