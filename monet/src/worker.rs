use std::{
    any::TypeId,
    cell::{Cell, RefCell},
    convert::Infallible,
    future::Future,
    marker::PhantomData,
    panic::{AssertUnwindSafe, Location},
    pin::{Pin, pin},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use futures::{
    FutureExt, Stream,
    channel::oneshot,
    future::{Either, LocalBoxFuture, Shared, pending, poll_fn, select},
};
use futures_concurrency::future::{FutureGroup, Race};
use hyper::{server::conn::http1, service::service_fn};
use tracing::{Instrument, debug, error, field, info, info_span, warn};

use crate::{
    IntoResponse, Router, acceptor,
    control::Control,
    runtime,
    server::IntoApp,
    state::{State, StateType},
    stream::StreamExt,
};

/// Numbers the background tasks of all workers, so that the log lines of one task can be matched.
static NEXT_TASK_ID: AtomicU64 = AtomicU64::new(1);

type Task = Box<dyn for<'a> FnOnce(&'a State) -> LocalBoxFuture<'a, ()>>;

pub struct Worker(pub(crate) Rc<TaskQueue>);

#[derive(Default)]
pub(crate) struct TaskQueue {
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
pub struct FutureTask;
#[doc(hidden)]
pub struct NoStateTask;
#[doc(hidden)]
pub struct StateTask<T>(PhantomData<fn() -> T>);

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

impl<F> IntoWorkerTask<FutureTask> for F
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

impl<F> IntoWorkerTask<NoStateTask> for F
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
        impl<F, $($a),+> IntoWorkerTask<StateTask<($($a,)+)>> for F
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

pub fn run<R>(
    worker_id: usize,
    init: impl Future<Output = R>,
    mut inbox: acceptor::Inbox,
    ready_tx: std::sync::mpsc::Sender<()>,
    control: &Control,
    timeout: Duration,
    config: ConnectionConfig,
) where
    R: IntoApp,
{
    let app = async {
        let (router, mut state) = init.await.into_app();
        if !state.contains::<Control>() {
            state = state.add(control.clone());
        }
        let (worker, queue) = Worker::new();
        let state = state.add(worker);

        if let Err(message) = router.validate(&state) {
            panic!("{message}");
        }
        queue.set_state(&state);

        let mut tasks: FutureGroup<LocalBoxFuture<'_, ()>> = FutureGroup::new();
        let request_counter = Cell::new(0);
        let mut connections = FutureGroup::new();

        let (drain_tx, drain_rx) = oneshot::channel::<()>();
        let mut drain_tx = Some(drain_tx);
        let drain = drain_rx.shared();
        let mut deadline: Option<LocalBoxFuture<'static, ()>> = None;
        let mut forced = pin!(control.shutdown_forced());

        debug!(target: "monet::worker", "worker {worker_id} is ready");
        let _ = ready_tx.send(());
        drop(ready_tx);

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
                poll_fn(|cx| queue.poll(cx, &state, &mut tasks)).await;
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
                    let conn = serve(
                        stream,
                        &router,
                        &state,
                        drain.clone(),
                        config,
                        (worker_id, &request_counter),
                    );
                    connections.insert(AssertUnwindSafe(conn).catch_unwind());
                }
                Event::AcceptorStopped => {
                    debug!(
                        target: "monet::worker",
                        "worker {worker_id} is draining {} connection(s) and {} task(s)",
                        connections.len(),
                        tasks.len()
                    );
                    if let Some(drain_tx) = drain_tx.take() {
                        let _ = drain_tx.send(());
                    }
                    deadline = Some(Box::pin(runtime::sleep(timeout)));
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
    debug!(target: "monet::worker", "worker {worker_id} stopped");
}

/// `race` polls in order, so a stop wins, and the work that the worker has goes before a new
/// connection.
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
    pub(crate) max_header_size: Option<usize>,
    #[cfg(feature = "http2")]
    pub(crate) http2_max_concurrent_streams: u32,
    #[cfg(feature = "http2")]
    pub(crate) http2_keep_alive: Option<Duration>,
}

type Drain = Shared<oneshot::Receiver<()>>;

/// Serves an accepted connection until it closes. Once the worker drains, the connection finishes
/// the requests in flight and then closes, and one whose TLS handshake hasn't finished closes
/// at once. `worker_id` and the worker's count of `requests` make the id of each request.
async fn serve(
    stream: acceptor::Stream,
    router: &Router,
    state: &State,
    drain: Drain,
    config: ConnectionConfig,
    (worker_id, request_counter): (usize, &Cell<u64>),
) -> hyper::Result<()> {
    let ConnectionConfig {
        header_read_timeout,
        max_header_size,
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
    #[cfg(feature = "websocket")]
    let upgraded = Cell::new(None);
    #[cfg(feature = "http2")]
    let tasks = crate::http2::Tasks::default();
    #[cfg(all(feature = "websocket", feature = "http2"))]
    let spawner = tasks.spawner();
    let service = service_fn(|req: hyper::Request<_>| {
        #[cfg(all(feature = "websocket", feature = "http2"))]
        let spawner = spawner.clone();
        #[cfg(feature = "websocket")]
        let upgraded = &upgraded;
        request_counter.set(request_counter.get() + 1);
        let span = info_span!(
            target: "monet::span",
            "request",
            id = format_args!("{worker_id}-{}", request_counter.get()),
            method = %req.method(),
            path = %req.uri().path(),
            status = field::Empty,
        );
        let request_span = span.clone();
        async move {
            // The logs leave the query out, as it often holds tokens or other private data.
            let (method, uri, start) = (req.method().clone(), req.uri().clone(), Instant::now());
            #[cfg(feature = "grpc")]
            let grpc = crate::grpc::GrpcCall::of(req.headers());
            #[cfg(feature = "websocket")]
            let (mut req, slot) = crate::websocket::SocketSlot::attach(req, state);
            #[cfg(not(feature = "websocket"))]
            let mut req = crate::Request::from(req);
            req.parts.peer_addr = peer_addr;
            req.parts.tls = tls;
            let handler = AssertUnwindSafe(router.dispatch(req, state)).catch_unwind();
            #[cfg(feature = "grpc")]
            let handler = crate::grpc::until_deadline(grpc.as_ref(), handler);
            // A panicking handler gets a 500, instead of a connection that closes without a response.
            let response = handler.await.unwrap_or_else(|panic| {
                error!(%method, path = %uri.path(), "a handler panicked: {}", panic_message(&*panic));
                http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
            });
            // A gRPC call that ends before any message, such as at its deadline, has its status here.
            let grpc_status = match response.headers().get("grpc-status") {
                Some(code) => format!(" grpc-status={}", code.to_str().unwrap_or("?")),
                None => String::new(),
            };
            info!(
                target: "monet::request",
                "{method} {} {}{grpc_status} {:.1?}",
                uri.path(),
                response.status().as_u16(),
                start.elapsed()
            );
            request_span.record("status", response.status().as_u16());
            // An HTTP/2 socket is a stream of the connection, and runs beside its other requests.
            #[cfg(feature = "websocket")]
            if let Some(task) = slot.and_then(|slot| slot.take()) {
                match protocol {
                    runtime::Protocol::Http1 => upgraded.set(Some(task)),
                    #[cfg(feature = "http2")]
                    runtime::Protocol::Http2 => spawner.spawn(crate::websocket::run(task, state)),
                }
            }
            #[cfg(feature = "grpc")]
            let response = match &grpc {
                Some(call) => crate::grpc::finish(call, response).await,
                None => response,
            };
            Ok::<_, Infallible>(response)
        }
        .instrument(span)
    });
    let result = match protocol {
        runtime::Protocol::Http1 => {
            let mut builder = http1::Builder::new();
            builder
                .timer(runtime::timer())
                .header_read_timeout(header_read_timeout)
                .keep_alive(true);
            if let Some(bytes) = max_header_size {
                builder.max_header_size(bytes);
            }
            let conn = builder.serve_connection(io, service).with_upgrades();
            until_drained(conn, drain, |conn| conn.graceful_shutdown()).await
        }
        #[cfg(feature = "http2")]
        runtime::Protocol::Http2 => {
            let mut builder = hyper::server::conn::http2::Builder::new(tasks.clone());
            builder
                .timer(runtime::timer())
                .max_concurrent_streams(config.http2_max_concurrent_streams)
                .keep_alive_interval(config.http2_keep_alive);
            if let Some(interval) = config.http2_keep_alive {
                builder.keep_alive_timeout(interval);
            }
            if let Some(bytes) = max_header_size {
                builder.max_header_list_size(u32::try_from(bytes).unwrap_or(u32::MAX));
            }
            #[cfg(feature = "websocket")]
            builder.enable_connect_protocol();
            let conn = builder.serve_connection(io, service);
            // An HTTP/2 connection closes when no request is in flight for the header read timeout,
            // just as an HTTP/1.1 connection closes while it waits for its next request.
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
    #[cfg(feature = "websocket")]
    if let Some(task) = upgraded.take() {
        crate::websocket::run(task, state).await;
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

pub(crate) fn panic_message(panic: &(dyn std::any::Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message")
}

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
