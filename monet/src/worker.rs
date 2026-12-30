pub(crate) mod task;

use std::{
    cell::Cell,
    convert::Infallible,
    future::Future,
    panic::AssertUnwindSafe,
    pin::{Pin, pin},
    time::{Duration, Instant},
};

use futures::{
    FutureExt,
    future::{Either, LocalBoxFuture, pending, poll_fn, select},
};
use futures_concurrency::future::{FutureGroup, Race};
use hyper::{server::conn::http1, service::service_fn};
use tracing::{Instrument, debug, error, field, info, info_span, warn};

use crate::{
    IntoResponse, Router, acceptor,
    control::{Control, Latch, LatchListener},
    runtime,
    server::IntoApp,
    state::State,
    stream::StreamExt,
};
pub use task::Worker;

enum Event {
    ConnectionReceived(acceptor::Stream),
    AcceptorStopped,
    ConnectionClosed,
    TaskCompleted,
    ShutdownForced,
    DeadlinePassed,
}

pub(crate) async fn run<R>(
    worker_id: usize,
    app_fut: impl Future<Output = R>,
    mut inbox: acceptor::Inbox,
    ready_tx: std::sync::mpsc::Sender<()>,
    control: &Control,
    timeout: Duration,
    conn_config: ConnectionConfig,
) where
    R: IntoApp,
{
    let (router, mut state) = app_fut.await.into_app();
    if !state.contains::<Control>() {
        state = state.add(control.clone());
    }
    let (worker, task_queue) = Worker::new();
    let state = state.add(worker);

    if let Err(message) = router.validate(&state) {
        panic!("{message}");
    }
    task_queue.set_state(&state);

    let mut task_group: FutureGroup<LocalBoxFuture<'_, ()>> = FutureGroup::new();
    let request_counter = Cell::new(0);
    let mut connections = FutureGroup::new();

    let drain = Latch::new();

    let mut deadline: Option<LocalBoxFuture<'static, ()>> = None;
    let mut forced = pin!(control.shutdown_forced());

    debug!(target: "monet::worker", "worker {worker_id} is ready");
    let _ = ready_tx.send(());
    drop(ready_tx);

    loop {
        let draining = drain.has_fired();
        if draining && connections.is_empty() && task_group.is_empty() && task_queue.is_empty() {
            break;
        }

        let accept_fut = async {
            if draining {
                pending().await
            } else {
                match inbox.next().await {
                    Some(stream) => Event::ConnectionReceived(stream),
                    None => Event::AcceptorStopped,
                }
            }
        };

        let conns_fut = async {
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
            poll_fn(|cx| task_queue.poll(cx, &state, &mut task_group)).await;
            Event::TaskCompleted
        };

        let stop_fut = async {
            let forced = forced.as_mut().map(|_| Event::ShutdownForced);
            match deadline.as_mut() {
                Some(deadline) => {
                    let passed = deadline.as_mut().map(|_| Event::DeadlinePassed);
                    (forced, passed).race().await
                }
                None => forced.await,
            }
        };

        match (stop_fut, conns_fut, tasks_fut, accept_fut).race().await {
            Event::ConnectionReceived(stream) => {
                let conn = serve(
                    stream,
                    &router,
                    &state,
                    drain.listen(),
                    conn_config,
                    worker_id,
                    &request_counter,
                );
                connections.insert(AssertUnwindSafe(conn).catch_unwind());
            }
            Event::AcceptorStopped => {
                debug!(
                    target: "monet::worker",
                    "worker {worker_id} is draining {} connection(s) and {} task(s)",
                    connections.len(),
                    task_group.len()
                );
                drain.fire();
                deadline = Some(Box::pin(runtime::sleep(timeout)));
            }
            Event::ConnectionClosed => (),
            Event::TaskCompleted => (),
            Event::ShutdownForced => {
                if !connections.is_empty() || !task_group.is_empty() {
                    warn!(
                        "Stopping now: dropping {} connection(s) and {} task(s)",
                        connections.len(),
                        task_group.len()
                    );
                }
                break;
            }
            Event::DeadlinePassed => {
                warn!(
                    "The shutdown timeout has passed: dropping {} connection(s) and {} task(s)",
                    connections.len(),
                    task_group.len()
                );
                break;
            }
        }
    }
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

async fn serve2(
    stream: acceptor::Stream,
    router: &Router,
    state: &State,
    drain: &LatchListener,
    config: ConnectionConfig,
    worker_id: usize,
    request_counter: &Cell<u64>,
) -> hyper::Result<()> {
    let ConnectionConfig {
        header_read_timeout,
        max_header_size,
        ..
    } = config;

    let (peer_addr, is_tls) = (stream.peer_addr(), stream.is_tls());

    let io = connect(stream, header_read_timeout).map(Some);

    let (io, protocol) = match (io, drain.clone().map(|_| None)).race().await {
        Some(Ok(io)) => io,
        Some(Err(e)) => {
            debug!("cannot set up a connection from {peer_addr:?}: {e}");
            return Ok(());
        }
        None => return Ok(()),
    };

    #[cfg(feature = "websocket")]
    let upgraded = Cell::new(None);

    #[cfg(feature = "http2")]
    let tasks = crate::http2::TaskSet::default();

    #[cfg(all(feature = "websocket", feature = "http2"))]
    let spawner = tasks.spawner();

    Ok(())
}

/// Serves an accepted connection. Once the worker start to drain, the connection finishes
/// the in-flight requests and then closes. For the one whose TLS handshake hasn't finished,
/// it closes immediately.
async fn serve(
    stream: acceptor::Stream,
    router: &Router,
    state: &State,
    drain: LatchListener,
    config: ConnectionConfig,
    worker_id: usize,
    request_counter: &Cell<u64>,
) -> hyper::Result<()> {
    let ConnectionConfig {
        header_read_timeout,
        max_header_size,
        ..
    } = config;
    let (peer_addr, is_tls) = (stream.peer_addr(), stream.is_tls());
    let io = connect(stream, header_read_timeout).map(Some);
    let (io, protocol) = match (io, drain.clone().map(|_| None)).race().await {
        Some(Ok(io)) => io,
        Some(Err(e)) => {
            debug!("cannot set up a connection from {peer_addr:?}: {e}");
            return Ok(());
        }
        None => return Ok(()),
    };

    #[cfg(feature = "websocket")]
    let upgraded = Cell::new(None);

    #[cfg(feature = "http2")]
    let h2_taskset = crate::http2::TaskSet::default();

    #[cfg(all(feature = "websocket", feature = "http2"))]
    let spawner = h2_taskset.spawner();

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
            request_id = field::Empty,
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
            req.parts.tls = is_tls;
            let handler = AssertUnwindSafe(router.dispatch(req, state)).catch_unwind();

            #[cfg(feature = "grpc")]
            let handler = crate::grpc::until_deadline(grpc.as_ref(), handler);

            // A panicking handler gets a 500, instead of a connection that closes without a response.
            let response = handler.await.unwrap_or_else(|panic| {
                error!(%method, path = %uri.path(), "a handler panicked: {}", to_str(&*panic));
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
            let mut builder = hyper::server::conn::http2::Builder::new(h2_taskset.clone());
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
                    Some(limit) => h2_taskset.idle_for(limit).await,
                    None => pending().await,
                }
            };
            let close = (drain.map(|_| ()), idle).race();
            h2_taskset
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
    let timeout_fut = async {
        runtime::sleep(timeout).await;
        Err(std::io::ErrorKind::TimedOut.into())
    };
    (connect, timeout_fut).race().await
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
            to_str(&*panic)
        ),
    }
}

pub(crate) fn to_str(panic: &(dyn std::any::Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message")
}
