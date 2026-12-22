//! HTTP/2 without TLS (h2c), for clients that know that the server speaks it.

#![cfg(feature = "http2")]

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{LazyLock, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use futures::channel::oneshot;
use http::Version;
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::rt::{TokioExecutor, TokioIo};
use monet::{Control, Request, Router, Server, router::get};

/// Lets the `/wait` handler wait until a test opens the gate.
struct Gate {
    open: Mutex<Option<oneshot::Sender<()>>>,
    opened: Mutex<Option<oneshot::Receiver<()>>>,
}

static WAIT: LazyLock<Gate> = LazyLock::new(|| {
    let (tx, rx) = oneshot::channel();
    Gate {
        open: Mutex::new(Some(tx)),
        opened: Mutex::new(Some(rx)),
    }
});

async fn hello(req: Request) -> String {
    format!("{:?}", req.version())
}

/// Runs a server, and returns its handle and a channel that receives once `run` returns.
fn serve(
    server: impl FnOnce(Server<fn() -> Router>) -> Server<fn() -> Router, monet::test_util::Bound>,
) -> (Control, mpsc::Receiver<()>) {
    fn router() -> Router {
        let router = Router::new().at("/", get(hello)).at(
            "/wait",
            get(async |_: Request| {
                let opened = WAIT.opened.lock().unwrap().take().unwrap();
                let _ = opened.await;
                "waited"
            }),
        );
        /// Replies with its message once the server has started to stop.
        #[cfg(feature = "grpc")]
        async fn reply_after_stop(
            req: Request,
            control: &Control,
        ) -> Result<monet::grpc::Reply<Bytes>, monet::grpc::Status> {
            let message: Bytes = req.into_grpc().await?;
            control.shutdown_triggered().await;
            Ok(monet::grpc::Reply::new(message))
        }
        // Replies with the messages it receives, as raw bytes.
        #[cfg(feature = "grpc")]
        let router = router
            .at("/grpc-after-stop", monet::router::post(reply_after_stop))
            .at(
                "/grpc",
                monet::router::post(async |req: Request, control: &Control| {
                    let messages = req.into_grpc_stream::<Bytes>();
                    monet::grpc::ReplyStream::new(messages, control.shutdown_triggered())
                }),
            )
            .at(
                "/grpc-panic",
                monet::router::post(async |_: Request| -> &'static str { panic!("on purpose") }),
            )
            .at(
                "/grpc-stall",
                monet::router::post(async |req: Request, control: &Control| {
                    use monet::stream::StreamExt;
                    let messages = req.into_grpc_stream::<Bytes>().take(1);
                    let messages = messages.chain(monet::stream::pending());
                    monet::grpc::ReplyStream::new(messages, control.shutdown_triggered())
                }),
            )
            .at(
                "/grpc-flood",
                monet::router::post(async |_: Request, control: &Control| {
                    // At least 256 bytes, or h2 clients refuse a flood of small frames.
                    let message = Bytes::from(vec![7; 1024]);
                    let messages = monet::stream::repeat(Ok(message));
                    monet::grpc::ReplyStream::new(messages, control.shutdown_triggered())
                }),
            );
        router
    }
    let server = server(Server::new(router as fn() -> Router))
        .workers(1)
        .disable_signal();
    let control = server.control();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        server.run();
        let _ = tx.send(());
    });
    (control, rx)
}

fn stop(control: &Control, stopped: &mpsc::Receiver<()>) {
    control.trigger_shutdown();
    stopped
        .recv_timeout(Duration::from_secs(5))
        .expect("`run` didn't return");
}

fn connect(port: u16) -> TcpStream {
    let start = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => return stream,
            Err(_) if start.elapsed() < Duration::from_secs(5) => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) => panic!("cannot connect: {e}"),
        }
    }
}

/// Sends `GET /` with HTTP/2 from the first byte on, and returns the version and the body of the
/// response.
async fn get_with_http2<T>(io: T) -> (Version, String)
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    send_get(&mut http2_client(io).await, "/").await
}

/// Starts an HTTP/2 connection from the first byte on.
async fn http2_client<T>(io: T) -> hyper::client::conn::http2::SendRequest<Empty<Bytes>>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (send, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(io))
            .await
            .unwrap();
    tokio::spawn(conn);
    send
}

/// Sends `GET path`, and returns the version and the body of the response.
async fn send_get(
    send: &mut hyper::client::conn::http2::SendRequest<Empty<Bytes>>,
    path: &str,
) -> (Version, String) {
    let req = hyper::Request::get(format!("http://localhost{path}"))
        .body(Empty::<Bytes>::new())
        .unwrap();
    let response = send.send_request(req).await.unwrap();
    let version = response.version();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (version, String::from_utf8(body.to_vec()).unwrap())
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn a_client_that_opens_with_the_http2_preface_gets_http2() {
    let (control, stopped) = serve(|server| server.bind(("127.0.0.1", 39692)));
    let stream = connect(39692);
    stream.set_nonblocking(true).unwrap();
    let (version, body) =
        block_on(async { get_with_http2(tokio::net::TcpStream::from_std(stream).unwrap()).await });
    assert_eq!(version, Version::HTTP_2);
    assert_eq!(body, "HTTP/2.0");
    stop(&control, &stopped);
}

#[test]
fn an_http1_client_on_the_same_port_gets_http1_even_one_byte_at_a_time() {
    let (control, stopped) = serve(|server| server.bind(("127.0.0.1", 39693)));
    let mut stream = connect(39693);
    // The first bytes are shorter than the preface, so telling the two apart takes several reads.
    for byte in b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n" {
        stream.write_all(&[*byte]).unwrap();
        thread::sleep(Duration::from_millis(1));
    }
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    assert!(response.ends_with("HTTP/1.1"), "{response}");
    stop(&control, &stopped);
}

#[test]
fn a_client_that_closes_before_its_first_request_leaves_the_server_serving() {
    let (control, stopped) = serve(|server| server.bind(("127.0.0.1", 39694)));
    let mut early = connect(39694);
    // Part of the preface, then the end of the connection.
    early.write_all(b"PRI * HTTP").unwrap();
    drop(early);
    let stream = connect(39694);
    stream.set_nonblocking(true).unwrap();
    let (version, _) =
        block_on(async { get_with_http2(tokio::net::TcpStream::from_std(stream).unwrap()).await });
    assert_eq!(version, Version::HTTP_2);
    stop(&control, &stopped);
}

#[cfg(unix)]
#[test]
fn a_unix_socket_serves_http2_too() {
    let path = std::env::temp_dir().join(format!("monet-test-{}-h2c.sock", std::process::id()));
    let (control, stopped) = serve(|server| server.bind_unix(&path));
    let start = Instant::now();
    let stream = loop {
        match std::os::unix::net::UnixStream::connect(&path) {
            Ok(stream) => break stream,
            Err(_) if start.elapsed() < Duration::from_secs(5) => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) => panic!("cannot connect: {e}"),
        }
    };
    stream.set_nonblocking(true).unwrap();
    let (version, body) =
        block_on(async { get_with_http2(tokio::net::UnixStream::from_std(stream).unwrap()).await });
    assert_eq!((version, body.as_str()), (Version::HTTP_2, "HTTP/2.0"));
    stop(&control, &stopped);
}

#[test]
fn a_connection_has_no_more_requests_in_flight_than_the_limit() {
    let (control, stopped) = serve(|server| {
        server
            .bind(("127.0.0.1", 39695))
            .http2_max_concurrent_streams(1)
    });
    let stream = connect(39695);
    stream.set_nonblocking(true).unwrap();
    block_on(async {
        let send = http2_client(tokio::net::TcpStream::from_std(stream).unwrap()).await;
        let (mut first, mut second) = (send.clone(), send);
        let waiting = tokio::spawn(async move { send_get(&mut first, "/wait").await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        // The second request waits for a free stream, until the first one finishes.
        let mut next = tokio::spawn(async move { send_get(&mut second, "/").await });
        let early = tokio::time::timeout(Duration::from_millis(300), &mut next).await;
        assert!(early.is_err(), "the second request ran beside the first");
        let _ = WAIT.open.lock().unwrap().take().unwrap().send(());
        assert_eq!(waiting.await.unwrap().1, "waited");
        assert_eq!(next.await.unwrap().1, "HTTP/2.0");
    });
    stop(&control, &stopped);
}

#[test]
fn the_header_limit_can_be_raised_and_lowered() {
    async fn status(port: u16, size: usize) -> u16 {
        let stream = connect(port);
        stream.set_nonblocking(true).unwrap();
        let mut send = http2_client(tokio::net::TcpStream::from_std(stream).unwrap()).await;
        let req = hyper::Request::get("http://localhost/")
            .header("token", "x".repeat(size))
            .body(Empty::<Bytes>::new())
            .unwrap();
        send.send_request(req).await.unwrap().status().as_u16()
    }
    let (default, default_stopped) = serve(|server| server.bind(("127.0.0.1", 39708)));
    let (raised, raised_stopped) =
        serve(|server| server.bind(("127.0.0.1", 39709)).max_header_size(64 * 1024));
    let (lowered, lowered_stopped) =
        serve(|server| server.bind(("127.0.0.1", 39710)).max_header_size(1024));
    block_on(async {
        assert_eq!(status(39708, 20 * 1024).await, 431);
        assert_eq!(status(39709, 20 * 1024).await, 200);
        assert_eq!(status(39710, 500).await, 200);
        assert_eq!(status(39710, 1500).await, 431);
    });
    stop(&default, &default_stopped);
    stop(&raised, &raised_stopped);
    stop(&lowered, &lowered_stopped);
}

/// Serves `/hang`, whose handler sends on the returned channels when it starts and is dropped, and
/// `/slow`, which answers after a second.
fn serve_with_keep_alive(
    port: u16,
    interval: Option<Duration>,
) -> (mpsc::Receiver<()>, mpsc::Receiver<()>) {
    struct OnDrop(mpsc::Sender<()>);
    impl Drop for OnDrop {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let (started_tx, started) = mpsc::channel();
    let (dropped_tx, dropped) = mpsc::channel();
    thread::spawn(move || {
        Server::new(move || {
            let (started, dropped) = (started_tx.clone(), dropped_tx.clone());
            Router::new()
                .at(
                    "/hang",
                    get(move |_: Request| {
                        let (started, dropped) = (started.clone(), OnDrop(dropped.clone()));
                        async move {
                            let _dropped = dropped;
                            let _ = started.send(());
                            std::future::pending::<&'static str>().await
                        }
                    }),
                )
                .at(
                    "/slow",
                    get(async |_: Request| {
                        monet::rt::time::sleep(Duration::from_secs(1)).await;
                        "slow"
                    }),
                )
        })
        .bind(("127.0.0.1", port))
        .workers(1)
        .http2_keep_alive(interval)
        .disable_signal()
        .run()
    });
    (started, dropped)
}

/// Sends `GET /hang` as raw frames, so that nothing answers the server's pings.
fn hang_silently(port: u16) -> TcpStream {
    let mut stream = connect(port);
    let mut bytes = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    bytes.extend([0, 0, 0, 4, 0, 0, 0, 0, 0]); // an empty SETTINGS frame
    // `:method: GET`, `:scheme: http`, `:path: /hang` and `:authority: t`
    let headers = b"\x82\x86\x04\x05/hang\x01\x01t";
    bytes.extend([0, 0, headers.len() as u8, 1, 0x05, 0, 0, 0, 1]);
    bytes.extend(headers);
    stream.write_all(&bytes).unwrap();
    stream
}

#[test]
fn a_client_that_answers_no_ping_is_disconnected_and_its_handler_dropped() {
    let (started, dropped) = serve_with_keep_alive(39711, Some(Duration::from_millis(200)));
    let mut stream = hang_silently(39711);
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    dropped
        .recv_timeout(Duration::from_secs(5))
        .expect("the handler still runs");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut rest = Vec::new();
    if let Err(e) = stream.read_to_end(&mut rest) {
        assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset, "{e}");
    }

    // A client that answers keeps its connection, through several pings.
    let stream = connect(39711);
    stream.set_nonblocking(true).unwrap();
    block_on(async {
        let mut send = http2_client(tokio::net::TcpStream::from_std(stream).unwrap()).await;
        assert_eq!(send_get(&mut send, "/slow").await.1, "slow");
    });
}

#[test]
fn without_keep_alive_a_silent_client_keeps_its_connection() {
    let (started, dropped) = serve_with_keep_alive(39712, None);
    let _stream = hang_silently(39712);
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(dropped.recv_timeout(Duration::from_secs(1)).is_err());
}

#[cfg(feature = "grpc")]
#[test]
fn a_grpc_reply_ends_with_its_status_in_the_trailers() {
    let (control, stopped) = serve(|server| server.bind(("127.0.0.1", 39703)));
    let stream = connect(39703);
    stream.set_nonblocking(true).unwrap();
    block_on(async {
        let io = TokioIo::new(tokio::net::TcpStream::from_std(stream).unwrap());
        let (mut send, conn) = hyper::client::conn::http2::handshake(TokioExecutor::new(), io)
            .await
            .unwrap();
        tokio::spawn(conn);
        // A `BytesValue` of "hi", prefixed with its compression flag and length.
        let message = Bytes::from_static(&[0, 0, 0, 0, 4, 0x0a, 2, b'h', b'i']);
        let req = hyper::Request::post("http://localhost/grpc")
            .header("content-type", "application/grpc")
            .body(http_body_util::Full::new(message.clone()))
            .unwrap();
        let response = send.send_request(req).await.unwrap();
        let body = response.into_body().collect().await.unwrap();
        assert_eq!(body.trailers().unwrap()["grpc-status"], "0");
        assert_eq!(body.to_bytes(), message);

        // A response that isn't gRPC reaches the client as a status in the headers.
        for (path, code) in [("/nowhere", "12"), ("/grpc-panic", "2")] {
            let req = hyper::Request::post(format!("http://localhost{path}"))
                .header("content-type", "application/grpc")
                .body(http_body_util::Full::new(message.clone()))
                .unwrap();
            let response = send.send_request(req).await.unwrap();
            assert_eq!(response.status(), 200, "{path}");
            assert_eq!(response.headers()["grpc-status"], code, "{path}");
        }

        // A reply that is still running at the client's deadline ends with DEADLINE_EXCEEDED.
        let req = hyper::Request::post("http://localhost/grpc-stall")
            .header("content-type", "application/grpc")
            .header("grpc-timeout", "100m")
            .body(http_body_util::Full::new(message.clone()))
            .unwrap();
        let response = send.send_request(req).await.unwrap();
        let body = response.into_body().collect().await.unwrap();
        assert_eq!(body.trailers().unwrap()["grpc-status"], "4");
        assert_eq!(body.to_bytes(), message);
    });
    stop(&control, &stopped);
}

#[cfg(feature = "grpc")]
#[test]
fn a_grpc_reply_stream_ends_with_unavailable_when_the_server_stops_but_a_reply_doesnt() {
    let (control, stopped) = serve(|server| server.bind(("127.0.0.1", 39704)));
    let stream = connect(39704);
    stream.set_nonblocking(true).unwrap();
    block_on(async {
        let io = TokioIo::new(tokio::net::TcpStream::from_std(stream).unwrap());
        let (mut send, conn) = hyper::client::conn::http2::handshake(TokioExecutor::new(), io)
            .await
            .unwrap();
        tokio::spawn(conn);
        let message = Bytes::from_static(&[0, 0, 0, 0, 4, 0x0a, 2, b'h', b'i']);
        // A unary call whose reply is made after the stop starts.
        let req = hyper::Request::post("http://localhost/grpc-after-stop")
            .header("content-type", "application/grpc")
            .body(http_body_util::Full::new(message.clone()))
            .unwrap();
        let unary = tokio::spawn(send.send_request(req));

        // A stream that waits for its next message, and one that always has the next ready.
        let mut bodies = Vec::new();
        for path in ["/grpc-stall", "/grpc-flood"] {
            let req = hyper::Request::post(format!("http://localhost{path}"))
                .header("content-type", "application/grpc")
                .body(http_body_util::Full::new(message.clone()))
                .unwrap();
            let mut body = send.send_request(req).await.unwrap().into_body();
            let first = body.frame().await.unwrap().unwrap();
            assert!(first.is_data(), "{path}");
            bodies.push((path, body));
        }

        control.trigger_shutdown();
        for (path, body) in bodies {
            let rest = body.collect().await.unwrap();
            assert_eq!(rest.trailers().unwrap()["grpc-status"], "14", "{path}");
        }
        let unary = unary
            .await
            .unwrap()
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap();
        assert_eq!(unary.trailers().unwrap()["grpc-status"], "0");
        assert_eq!(unary.to_bytes(), message);
    });
    stopped
        .recv_timeout(Duration::from_secs(5))
        .expect("`run` didn't return");
}
