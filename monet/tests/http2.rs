//! HTTP/2 without TLS (h2c), for clients that know that the server speaks it.

#![cfg(feature = "http2")]

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use http::Version;
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::rt::{TokioExecutor, TokioIo};
use monet::{Request, Router, Server, ShutdownHandle, get};

async fn hello(req: Request) -> String {
    format!("{:?}", req.version())
}

/// Runs a server, and returns its handle and a channel that receives once `run` returns.
fn serve(
    server: impl FnOnce(Server<fn() -> Router>) -> Server<fn() -> Router, monet::Bound>,
) -> (ShutdownHandle, mpsc::Receiver<()>) {
    fn router() -> Router {
        Router::new().at("/", get(hello))
    }
    let server = server(Server::new(router as fn() -> Router))
        .workers(1)
        .disable_signals();
    let shutdown = server.shutdown_handle();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        server.run();
        let _ = tx.send(());
    });
    (shutdown, rx)
}

fn stop(shutdown: &ShutdownHandle, stopped: &mpsc::Receiver<()>) {
    shutdown.start();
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
    let (mut send, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(io))
            .await
            .unwrap();
    tokio::spawn(conn);
    let req = hyper::Request::get("http://localhost/")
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
    let (shutdown, stopped) = serve(|server| server.bind(("127.0.0.1", 39692)));
    let stream = connect(39692);
    stream.set_nonblocking(true).unwrap();
    let (version, body) =
        block_on(async { get_with_http2(tokio::net::TcpStream::from_std(stream).unwrap()).await });
    assert_eq!(version, Version::HTTP_2);
    assert_eq!(body, "HTTP/2.0");
    stop(&shutdown, &stopped);
}

#[test]
fn an_http1_client_on_the_same_port_gets_http1_even_one_byte_at_a_time() {
    let (shutdown, stopped) = serve(|server| server.bind(("127.0.0.1", 39693)));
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
    stop(&shutdown, &stopped);
}

#[test]
fn a_client_that_closes_before_its_first_request_leaves_the_server_serving() {
    let (shutdown, stopped) = serve(|server| server.bind(("127.0.0.1", 39694)));
    let mut early = connect(39694);
    // Part of the preface, then the end of the connection.
    early.write_all(b"PRI * HTTP").unwrap();
    drop(early);
    let stream = connect(39694);
    stream.set_nonblocking(true).unwrap();
    let (version, _) =
        block_on(async { get_with_http2(tokio::net::TcpStream::from_std(stream).unwrap()).await });
    assert_eq!(version, Version::HTTP_2);
    stop(&shutdown, &stopped);
}

#[cfg(unix)]
#[test]
fn a_unix_socket_serves_http2_too() {
    let path = std::env::temp_dir().join(format!("monet-test-{}-h2c.sock", std::process::id()));
    let (shutdown, stopped) = serve(|server| server.bind_unix(&path));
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
    stop(&shutdown, &stopped);
}
