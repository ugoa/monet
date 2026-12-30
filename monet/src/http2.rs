//! The tasks of an HTTP/2 connection.
//!
//! hyper's HTTP/2 server runs each request of a connection as a task of its own, which it hands
//! to an executor. monet's handlers aren't `Send` and borrow the worker's router and state, so
//! they can't go to a runtime's spawner. The connection runs them itself instead: [`Tasks`]
//! collects them, and [`Tasks::run`] polls them together with the connection.
//!
//! Each request in flight is a task, so the tasks also tell when a connection is idle, which
//! [`Tasks::idle_for`] waits for.
//!
//! A plain connection speaks HTTP/2 without TLS (h2c) if it opens with HTTP/2's preface, which a
//! client sends when it knows that the server speaks HTTP/2. [`sniff`] reads the start of the
//! connection to tell, and [`Rewind`] hands the bytes that it read back to hyper.

use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    io,
    pin::{Pin, pin},
    rc::Rc,
    task::{Context, Poll, Waker, ready},
    time::{Duration, Instant},
};

use bytes::Bytes;
use futures::future::LocalBoxFuture;
use futures_concurrency::future::FutureGroup;

use crate::{runtime::Protocol, stream::StreamExt};

/// The executor of one HTTP/2 connection, whose tasks may borrow for `'a`.
#[derive(Clone, Default)]
pub(crate) struct TaskSet<'a>(Rc<RefCell<Spawned<'a>>>);

struct Spawned<'a> {
    /// The tasks that hyper spawned since `run` last took them.
    new: Vec<LocalBoxFuture<'a, ()>>,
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

impl<'a, F> hyper::rt::Executor<F> for TaskSet<'a>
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

/// A handle that spawns onto a connection's [`Tasks`] without keeping them alive, for the futures
/// that the tasks hold themselves, such as a request that starts a WebSocket.
#[cfg(feature = "websocket")]
#[derive(Clone)]
pub(crate) struct Spawner<'a>(std::rc::Weak<RefCell<Spawned<'a>>>);

#[cfg(feature = "websocket")]
impl<'a> Spawner<'a> {
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + 'a) {
        if let Some(spawned) = self.0.upgrade() {
            hyper::rt::Executor::execute(&TaskSet(spawned), task);
        }
    }
}

impl<'a> TaskSet<'a> {
    #[cfg(feature = "websocket")]
    pub(crate) fn spawner(&self) -> Spawner<'a> {
        Spawner(Rc::downgrade(&self.0))
    }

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

/// The bytes that open an HTTP/2 connection, before its first frame.
const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// Reads the start of a plain connection until it is clear whether it opens with HTTP/2's
/// preface, and returns the connection with those bytes put back, and its version. A client that
/// closes the connection early gets HTTP/1.1, which sees the end of the connection too.
pub(crate) async fn sniff<T>(mut io: T) -> io::Result<(Rewind<T>, Protocol)>
where
    T: hyper::rt::Read + Unpin,
{
    let mut read = [0; PREFACE.len()];
    let mut len = 0;
    let protocol = loop {
        let bytes_read = poll_fn(|cx| {
            let mut buf = hyper::rt::ReadBuf::new(&mut read[len..]);
            ready!(Pin::new(&mut io).poll_read(cx, buf.unfilled()))?;
            Poll::Ready(Ok::<_, io::Error>(buf.filled().len()))
        })
        .await?;
        len += bytes_read;
        if bytes_read == 0 || read[..len] != PREFACE[..len] {
            break Protocol::Http1;
        }
        if len == PREFACE.len() {
            break Protocol::Http2;
        }
    };
    let io = Rewind {
        read: Bytes::copy_from_slice(&read[..len]),
        inner: io,
    };
    Ok((io, protocol))
}

/// A connection whose first bytes have been read already. It returns them again before the rest.
pub(crate) struct Rewind<T> {
    read: Bytes,
    inner: T,
}

impl<T> Rewind<T> {
    /// A connection that nothing has been read from.
    pub(crate) fn new(inner: T) -> Self {
        Self {
            read: Bytes::new(),
            inner,
        }
    }
}

impl<T: hyper::rt::Read + Unpin> hyper::rt::Read for Rewind<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        if self.read.is_empty() {
            return Pin::new(&mut self.inner).poll_read(cx, buf);
        }
        let bytes_to_copy = self.read.len().min(buf.remaining());
        buf.put_slice(&self.read[..bytes_to_copy]);
        self.read = self.read.slice(bytes_to_copy..);
        Poll::Ready(Ok(()))
    }
}

impl<T: hyper::rt::Write + Unpin> hyper::rt::Write for Rewind<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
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
            let tasks = TaskSet::default();
            let connection = async {
                tasks.execute(async {
                    let _ = opened.await;
                    done.set(true);
                });
                "closed"
            };
            let run = async { (tasks.run(connection).await, done.get()) };
            // Lets the task finish only after `run` has been polled a few times, so `run` must wait
            // for it after the connection has closed.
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
            let tasks = TaskSet::default();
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
            // The idle time starts when the task finishes, after three limits, and lasts one limit.
            assert!(start.elapsed() >= limit * 4, "{:?}", start.elapsed());
        });
    }

    #[test]
    fn a_task_spawned_by_a_task_runs_too() {
        crate::runtime::block_on(async {
            let tasks = TaskSet::default();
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
