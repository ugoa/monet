use std::{
    any::TypeId,
    cell::RefCell,
    convert::Infallible,
    future::Future,
    marker::PhantomData,
    panic::AssertUnwindSafe,
    pin::{Pin, pin},
    rc::Rc,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Duration,
};

use futures::{
    channel::oneshot,
    future::{Either, Shared, pending, poll_fn, select},
    stream::StreamExt,
};
use futures_concurrency::future::{FutureGroup, Race};
use futures_util::{FutureExt, Stream};
use hyper::{server::conn::http1, service::service_fn};
use tracing::{debug, error, info, warn};

use crate::{
    IntoResponse, Response, Router, acceptor,
    router::report_missing,
    runtime,
    server::IntoApp,
    shutdown::{Shutdown, ShutdownHandle},
    state::{StateMetadata, States},
};

pub(crate) type TaskFut<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

type Task = Box<dyn for<'a> FnOnce(&'a States) -> TaskFut<'a>>;

pub struct Worker(pub(crate) Rc<Queue>);

#[derive(Default)]
pub(crate) struct Queue {
    tasks: RefCell<Vec<Task>>,
    waker: RefCell<Option<Waker>>,
    states: RefCell<Vec<(TypeId, &'static str)>>,
}

impl Worker {
    pub(crate) fn new() -> (Self, Rc<Queue>) {
        let queue = Rc::new(Queue::default());
        (Self(Rc::clone(&queue)), queue)
    }

    pub fn spawn<M>(&self, task: impl IntoTask<M>) {
        let PendingTask { run, needs } = task.into_task();
        self.0.check_states("spawn", &needs);

        self.0.tasks.borrow_mut().push(run);
        let waker = self.0.waker.borrow().clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl Queue {
    pub(crate) fn set_states(&self, states: &States) {
        *self.states.borrow_mut() = states.provided();
    }

    /// Panics, naming `caller`, if this worker lacks any of the states in `needs`.
    pub(crate) fn check_states(&self, caller: &str, needs: &[StateMetadata]) {
        let provided = self.states.borrow();
        let missing: Vec<&str> = needs
            .iter()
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
        states: &'a States,
        tasks: &mut FutureGroup<TaskFut<'a>>,
    ) -> Poll<()> {
        *self.waker.borrow_mut() = Some(cx.waker().clone());

        let queued = std::mem::take(&mut *self.tasks.borrow_mut());
        for make in queued {
            let task = make(states);
            tasks.insert(Box::pin(async move {
                if AssertUnwindSafe(task).catch_unwind().await.is_err() {
                    tracing::error!("a background task panicked");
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
    needs: Vec<StateMetadata>,
}

#[doc(hidden)]
pub struct FutureTask;
#[doc(hidden)]
pub struct NoStatesTask;
#[doc(hidden)]
pub struct StatesTask<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a background task",
    label = "not a task",
    note = "a task is a future (`async {{ .. }}`), or an async closure that takes up to 23 states, \
            each as `&T`, in any order: `async |db: &Db, cfg: &Config| {{ .. }}`",
    note = "a state parameter needs its type written out, like `|db: &Db|`"
)]
pub trait IntoTask<M>: 'static {
    fn into_task(self) -> PendingTask;
}

impl<F> IntoTask<FutureTask> for F
where
    F: Future<Output = ()> + 'static,
{
    fn into_task(self) -> PendingTask {
        PendingTask {
            run: Box::new(move |_states| Box::pin(self)),
            needs: Vec::new(),
        }
    }
}

impl<F> IntoTask<NoStatesTask> for F
where
    F: AsyncFnOnce() + 'static,
{
    fn into_task(self) -> PendingTask {
        PendingTask {
            run: Box::new(move |_states| Box::pin(async move { self().await })),
            needs: Vec::new(),
        }
    }
}

enum Event {
    NewConnection(acceptor::Stream),
    AcceptorStopped,
    ConnectionClosed,
    TaskCompleted,
    Forced,
    DeadlinePassed,
}

macro_rules! impl_task {
    ($($a:ident),+) => {
        impl<F, $($a),+> IntoTask<StatesTask<($($a,)+)>> for F
        where
            F: AsyncFnOnce($(&$a),+) + 'static,
            $($a: 'static,)+
        {
            fn into_task(self) -> PendingTask {
                PendingTask {
                    run: Box::new(move |states: &States| {
                        Box::pin(async move { self($(states.expect::<$a>()),+).await })
                    }),
                    needs: vec![$(StateMetadata::of::<$a>()),+],
                }
            }
        }
    };
}

all_states!(impl_task);

pub fn run<R>(
    init: impl Future<Output = R>,
    mut inbox: acceptor::Inbox,
    ready: std::sync::mpsc::Sender<()>,
    shutdown: &Shutdown,
    config: ConnectionConfig,
) where
    R: IntoApp,
{
    crate::shutdown::enter_worker(ShutdownHandle(Arc::clone(&shutdown.control)));
    let app = async {
        let (router, mut states) = init.await.into_app();
        if !states.contains::<ShutdownHandle>() {
            states = states.add(ShutdownHandle(Arc::clone(&shutdown.control)));
        }
        let (worker, queue) = Worker::new();
        let states = states.add(worker);
        #[cfg(feature = "view")]
        crate::view::enter(states.get::<crate::View>().cloned());

        let problems = router.missing(&states);
        if !problems.is_empty() {
            panic!("{}", report_missing(problems, &states));
        }

        queue.set_states(&states);

        let mut tasks: FutureGroup<TaskFut<'_>> = FutureGroup::new();
        let mut connections = FutureGroup::new();

        let (drain_tx, drain_rx) = oneshot::channel::<()>();
        let mut drain_tx = Some(drain_tx);
        let drain = drain_rx.shared();
        let mut deadline: Option<Pin<Box<dyn Future<Output = ()>>>> = None;
        let mut forced = pin!(shutdown.control.forced.wait());

        let _ = ready.send(());
        drop(ready);

        loop {
            let draining = deadline.is_some();
            if draining && connections.is_empty() && tasks.is_empty() && queue.is_empty() {
                break;
            }

            let accept_fut = async {
                if draining {
                    return pending().await;
                }
                match inbox.next().await {
                    Some(stream) => Event::NewConnection(stream),
                    None => Event::AcceptorStopped,
                }
            };

            let connections_fut = async {
                if !connections.is_empty() {
                    if let Some(closed) = connections.next().await {
                        report_closed(closed);
                    }
                    Event::ConnectionClosed
                } else {
                    pending().await
                }
            };

            let tasks_fut = async {
                poll_fn(|cx| queue.poll(cx, &states, &mut tasks)).await;
                Event::TaskCompleted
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

            match next_event(stop_fut, connections_fut, tasks_fut, accept_fut).await {
                Event::NewConnection(stream) => {
                    let conn = serve(stream, &router, &states, drain.clone(), config);
                    connections.insert(AssertUnwindSafe(conn).catch_unwind());
                }
                Event::AcceptorStopped => {
                    info!(
                        "Draining {} connection(s) and {} task(s)",
                        connections.len(),
                        tasks.len()
                    );
                    if let Some(drain_tx) = drain_tx.take() {
                        let _ = drain_tx.send(());
                    }
                    deadline = Some(Box::pin(runtime::sleep(shutdown.timeout)));
                }
                Event::ConnectionClosed => (),
                Event::TaskCompleted => (),
                Event::Forced => {
                    if !connections.is_empty() || !tasks.is_empty() {
                        warn!(
                            "Stopping now: dropping {} connection(s) and {} task(s)",
                            connections.len(),
                            tasks.len()
                        );
                    }
                    break;
                }
                Event::DeadlinePassed => {
                    warn!(
                        "The shutdown timeout has passed: dropping {} connection(s) and {} task(s)",
                        connections.len(),
                        tasks.len()
                    );
                    break;
                }
            }
        }
    };

    runtime::block_on(app);
}

/// Waits for the next event of the worker loop. When several are ready at once, the earlier ones
/// win: a stop, so that a forced stop never waits; then the open connections and the tasks; and new
/// connections last, so that a burst of them can't hold up the work in progress. Each loop starts
/// a new race, which polls its futures in order, so the order of the arguments is the priority.
async fn next_event(
    stop: impl Future<Output = Event>,
    connections: impl Future<Output = Event>,
    tasks: impl Future<Output = Event>,
    accept: impl Future<Output = Event>,
) -> Event {
    (stop, connections, tasks, accept).race().await
}

/// How the worker serves its connections, as the server was set up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ConnectionConfig {
    pub(crate) header_read_timeout: Option<Duration>,
    #[cfg(feature = "http2")]
    pub(crate) http2_max_concurrent_streams: u32,
}

type Drain = Shared<oneshot::Receiver<()>>;

/// Serves an accepted connection until it closes. Once the worker drains, the connection finishes
/// the requests in flight and then closes, and one whose TLS handshake hasn't finished closes
/// at once.
async fn serve(
    stream: acceptor::Stream,
    router: &Router,
    states: &States,
    drain: Drain,
    config: ConnectionConfig,
) -> hyper::Result<()> {
    let ConnectionConfig {
        header_read_timeout,
        ..
    } = config;
    let (peer_addr, tls) = (stream.peer_addr(), stream.is_tls());
    let connect = connect(stream, header_read_timeout).map(Some);
    let (io, protocol) = match (connect, drain.clone().map(|_| None)).race().await {
        Some(Ok(io)) => io,
        Some(Err(e)) => {
            debug!("cannot set up a connection from {peer_addr:?}: {e}");
            return Ok(());
        }
        None => return Ok(()),
    };
    // The WebSocket of an HTTP/1.1 connection, which runs once hyper hands the connection over.
    #[cfg(feature = "ws")]
    let upgraded = std::cell::Cell::new(None);
    #[cfg(feature = "http2")]
    let tasks = crate::http2::Tasks::default();
    #[cfg(all(feature = "ws", feature = "http2"))]
    let spawner = tasks.spawner();
    let service = service_fn(|req: hyper::Request<_>| {
        #[cfg(all(feature = "ws", feature = "http2"))]
        let spawner = spawner.clone();
        #[cfg(feature = "ws")]
        let upgraded = &upgraded;
        async move {
            let (method, uri) = (req.method().clone(), req.uri().clone());
            #[cfg(feature = "ws")]
            let (mut req, slot) = crate::websocket::Slot::attach(req, states);
            #[cfg(not(feature = "ws"))]
            let mut req = crate::Request::from(req);
            req.parts.peer_addr = peer_addr;
            req.parts.tls = tls;
            let response = AssertUnwindSafe(router.dispatch(states, req))
                .catch_unwind()
                .await
                .unwrap_or_else(|panic| handler_panicked(&method, &uri, panic));
            // An HTTP/2 socket is a stream of the connection, and runs beside its other requests.
            #[cfg(feature = "ws")]
            if let Some(task) = slot.and_then(|slot| slot.take()) {
                match protocol {
                    runtime::Protocol::Http1 => upgraded.set(Some(task)),
                    #[cfg(feature = "http2")]
                    runtime::Protocol::Http2 => spawner.spawn(crate::websocket::run(task, states)),
                }
            }
            Ok::<_, Infallible>(response)
        }
    });
    let result = match protocol {
        runtime::Protocol::Http1 => {
            let conn = http1::Builder::new()
                .timer(runtime::timer())
                .header_read_timeout(header_read_timeout)
                .keep_alive(true)
                .serve_connection(io, service)
                .with_upgrades();
            until_drained(conn, drain, |conn| conn.graceful_shutdown()).await
        }
        #[cfg(feature = "http2")]
        runtime::Protocol::Http2 => {
            let mut builder = hyper::server::conn::http2::Builder::new(tasks.clone());
            builder
                .timer(runtime::timer())
                .max_concurrent_streams(config.http2_max_concurrent_streams);
            // Tells clients that they may open WebSockets on the connection's streams.
            #[cfg(feature = "ws")]
            builder.enable_connect_protocol();
            let conn = builder.serve_connection(io, service);
            // An HTTP/2 connection with no request in flight for as long as a client has for a
            // request's headers closes, as an HTTP/1.1 connection waiting for its next request does.
            let idle = async {
                match header_read_timeout {
                    Some(limit) => tasks.idle_for(limit).await,
                    None => pending().await,
                }
            };
            let close = (drain.map(|_| ()), idle).race();
            tasks
                .run(until_drained(conn, close, |conn| conn.graceful_shutdown()))
                .await
        }
    };
    #[cfg(feature = "ws")]
    if let Some(task) = upgraded.take() {
        crate::websocket::run(task, states).await;
    }
    result
}

/// A connection, ready for hyper. With HTTP/2 on, a plain connection gives back the bytes that
/// were read to tell HTTP/1.1 from HTTP/2.
#[cfg(feature = "http2")]
type Io = crate::http2::Rewind<runtime::Connection>;
#[cfg(not(feature = "http2"))]
type Io = runtime::Connection;

/// Moves an accepted stream onto the runtime, and finds the HTTP version that it speaks: from the
/// TLS handshake, or with HTTP/2 on, from how a plain connection starts. Either must finish
/// within the time that a client has for a request's headers.
async fn connect(
    stream: acceptor::Stream,
    timeout: Option<Duration>,
) -> std::io::Result<(Io, runtime::Protocol)> {
    let connect = async {
        #[cfg(feature = "http2")]
        let plain = !stream.is_tls();
        let (io, protocol) = runtime::connection(stream).await?;
        #[cfg(feature = "http2")]
        if plain {
            return crate::http2::sniff(io).await;
        }
        #[cfg(feature = "http2")]
        let io = crate::http2::Rewind::new(io);
        Ok((io, protocol))
    };
    let Some(timeout) = timeout else {
        return connect.await;
    };
    let timed_out = async {
        runtime::sleep(timeout).await;
        Err(std::io::ErrorKind::TimedOut.into())
    };
    (connect, timed_out).race().await
}

/// Runs `conn` until it closes. Once `drain` resolves, `graceful_shutdown` asks it to finish the
/// requests in flight and then close.
async fn until_drained<C: Future>(
    conn: C,
    drain: impl Future,
    graceful_shutdown: impl FnOnce(Pin<&mut C>),
) -> C::Output {
    let mut conn = pin!(conn);
    match select(conn.as_mut(), pin!(drain)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => {
            graceful_shutdown(conn.as_mut());
            conn.await
        }
    }
}

/// A panicking handler gets a 500, instead of a connection that closes without a response.
fn handler_panicked(
    method: &http::Method,
    uri: &http::Uri,
    panic: Box<dyn std::any::Any + Send>,
) -> Response {
    error!(%method, %uri, "a handler panicked: {}", panic_message(&*panic));
    http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Logs how a connection ended, unless it ended normally. A panic here happened outside a handler,
/// which catches its own: most likely in a response body, which hyper reads after the handler
/// has returned. An error, such as a client that went away mid-response, is common enough to log
/// only at the debug level.
fn report_closed(closed: std::thread::Result<hyper::Result<()>>) {
    match closed {
        Ok(Ok(())) => (),
        Ok(Err(e)) => debug!("a connection ended with an error: {e}"),
        Err(panic) => error!(
            "a connection panicked, outside a handler: {}",
            panic_message(&*panic)
        ),
    }
}

fn panic_message(panic: &(dyn std::any::Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message")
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

    /// The events that are ready, in the order that the worker loop passes them.
    fn first_of(stop: bool, connections: bool, tasks: bool, accept: bool) -> Event {
        let event =
            |ready: bool, event: Event| async move { if ready { event } else { pending().await } };
        let next = next_event(
            event(stop, Event::Forced),
            event(connections, Event::ConnectionClosed),
            event(tasks, Event::TaskCompleted),
            event(accept, Event::AcceptorStopped),
        );
        crate::runtime::block_on(next)
    }

    #[test]
    fn a_stop_wins_over_everything_else() {
        assert!(matches!(first_of(true, true, true, true), Event::Forced));
    }

    #[test]
    fn open_connections_go_before_tasks_and_new_connections() {
        assert!(matches!(
            first_of(false, true, true, true),
            Event::ConnectionClosed
        ));
    }

    #[test]
    fn tasks_go_before_new_connections() {
        assert!(matches!(
            first_of(false, false, true, true),
            Event::TaskCompleted
        ));
    }

    #[test]
    fn new_connections_go_when_nothing_else_is_ready() {
        assert!(matches!(
            first_of(false, false, false, true),
            Event::AcceptorStopped
        ));
    }

    struct Counter(Cell<u32>);
    struct Label(&'static str);

    fn worker_with(states: States) -> (States, Rc<Queue>) {
        let (worker, queue) = Worker::new();
        let states = states.add(worker);
        queue.set_states(&states);
        (states, queue)
    }

    #[test]
    fn task_borrows_the_state_and_can_queue_another_task() {
        crate::runtime::block_on(async {
            let (states, queue) = worker_with(States::new().add(Counter(Cell::new(0))));
            let worker = states.expect::<Worker>();
            let who = String::from("alice");

            worker.spawn(async move |counter: &Counter, worker: &Worker| {
                assert_eq!(who, "alice");
                counter.0.set(counter.0.get() + 1);

                worker.spawn(async |counter: &Counter| counter.0.set(counter.0.get() + 10));
            });

            let mut tasks = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| queue.poll(cx, &states, &mut tasks)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 11);
        });
    }

    #[test]
    fn a_task_can_use_any_of_the_states() {
        crate::runtime::block_on(async {
            let (states, queue) =
                worker_with(States::new().add(Counter(Cell::new(0))).add(Label("monet")));
            let worker = states.expect::<Worker>();

            worker.spawn(async |label: &Label| assert_eq!(label.0, "monet"));
            worker.spawn(async |counter: &Counter| counter.0.set(5));

            let mut tasks = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| queue.poll(cx, &states, &mut tasks)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 5);
        });
    }

    #[test]
    fn queueing_a_task_wakes_the_loop() {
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
        let mut tasks = FutureGroup::new();

        let polled = queue.poll(&mut Context::from_waker(&waker), &states, &mut tasks);
        assert!(polled.is_pending());
        assert_eq!(wakes.0.load(SeqCst), 0);

        worker.spawn(async {});
        assert_eq!(wakes.0.load(SeqCst), 1);
    }

    #[test]
    fn a_panicking_task_is_dropped_and_does_not_stop_the_loop() {
        crate::runtime::block_on(async {
            let (states, queue) = worker_with(States::new().add(Counter(Cell::new(0))));
            let worker = states.expect::<Worker>();

            worker.spawn(async |_: &Counter| panic!("boom, on purpose"));
            worker.spawn(async |counter: &Counter| counter.0.set(7));

            let mut tasks = FutureGroup::new();
            for _ in 0..2 {
                poll_fn(|cx| queue.poll(cx, &states, &mut tasks)).await;
            }
            assert_eq!(states.expect::<Counter>().0.get(), 7);
        });
    }

    #[test]
    #[should_panic(expected = "has no state of type")]
    fn a_task_panics_for_a_missing_state() {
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
    fn tasks_take_none_to_four_states_and_overlap_on_the_same_state() {
        crate::runtime::block_on(async {
            let (states, queue) = worker_with(
                States::new()
                    .add(Counter(Cell::new(0)))
                    .add(Label("monet"))
                    .add(Third(Cell::new(0)))
                    .add(Fourth(Cell::new(0))),
            );
            let worker = states.expect::<Worker>();

            worker.spawn(async {});
            worker.spawn(async || {});
            worker.spawn(async |c: &Counter| c.0.set(c.0.get() + 1));
            worker.spawn(async |c: &Counter, l: &Label| {
                crate::rt::time::sleep(std::time::Duration::from_millis(2)).await;
                c.0.set(c.0.get() + l.0.len() as u32);
            });
            worker.spawn(async |l: &Label, t: &Third| {
                crate::rt::time::sleep(std::time::Duration::from_millis(2)).await;
                t.0.set(l.0.len() as u32);
            });
            worker.spawn(async |l: &Label, t: &Third, f: &Fourth| {
                let _ = t;
                f.0.set(l.0.len() as u32 + 7);
            });
            worker.spawn(async |c: &Counter, l: &Label, t: &Third, f: &Fourth| {
                let _ = (l, t, f);
                c.0.set(c.0.get() + 100);
            });

            let mut tasks = FutureGroup::new();
            for _ in 0..7 {
                poll_fn(|cx| queue.poll(cx, &states, &mut tasks)).await;
            }

            assert_eq!(states.expect::<Counter>().0.get(), 106);
            assert_eq!(states.expect::<Third>().0.get(), 5);
            assert_eq!(states.expect::<Fourth>().0.get(), 12);
        });
    }

    macro_rules! numbered_states {
        ($($name:ident),+) => { $(struct $name(Cell<u32>);)+ };
    }
    #[rustfmt::skip]
    numbered_states!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17, S18, S19, S20, S21, S22, S23);

    #[test]
    fn a_task_can_take_23_states_in_any_order() {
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
                    .add(S16(Cell::new(0)))
                    .add(S17(Cell::new(0)))
                    .add(S18(Cell::new(0)))
                    .add(S19(Cell::new(0)))
                    .add(S20(Cell::new(0)))
                    .add(S21(Cell::new(0)))
                    .add(S22(Cell::new(0)))
                    .add(S23(Cell::new(0))),
            );
            let worker = states.expect::<Worker>();

            worker.spawn(
                async |s23: &S23,
                       s22: &S22,
                       s21: &S21,
                       s20: &S20,
                       s19: &S19,
                       s18: &S18,
                       s17: &S17,
                       s16: &S16,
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
                    s2.0.set(2);
                    s3.0.set(3);
                    s4.0.set(4);
                    s5.0.set(5);
                    s6.0.set(6);
                    s7.0.set(7);
                    s8.0.set(8);
                    s9.0.set(9);
                    s10.0.set(10);
                    s11.0.set(11);
                    s12.0.set(12);
                    s13.0.set(13);
                    s14.0.set(14);
                    s15.0.set(15);
                    s16.0.set(16);
                    s17.0.set(17);
                    s18.0.set(18);
                    s19.0.set(19);
                    s20.0.set(20);
                    s21.0.set(21);
                    s22.0.set(22);
                    s23.0.set(23);
                },
            );

            let mut tasks = FutureGroup::new();
            poll_fn(|cx| queue.poll(cx, &states, &mut tasks)).await;

            let sum = states.expect::<S1>().0.get()
                + states.expect::<S2>().0.get()
                + states.expect::<S3>().0.get()
                + states.expect::<S4>().0.get()
                + states.expect::<S5>().0.get()
                + states.expect::<S6>().0.get()
                + states.expect::<S7>().0.get()
                + states.expect::<S8>().0.get()
                + states.expect::<S9>().0.get()
                + states.expect::<S10>().0.get()
                + states.expect::<S11>().0.get()
                + states.expect::<S12>().0.get()
                + states.expect::<S13>().0.get()
                + states.expect::<S14>().0.get()
                + states.expect::<S15>().0.get()
                + states.expect::<S16>().0.get()
                + states.expect::<S17>().0.get()
                + states.expect::<S18>().0.get()
                + states.expect::<S19>().0.get()
                + states.expect::<S20>().0.get()
                + states.expect::<S21>().0.get()
                + states.expect::<S22>().0.get()
                + states.expect::<S23>().0.get();
            assert_eq!(sum, 276);
        });
    }
}
