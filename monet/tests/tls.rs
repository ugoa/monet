//! HTTPS listeners, and HTTP/2 on them.

#![cfg(feature = "tls")]

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{Arc, LazyLock, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use futures::channel::oneshot;
use http::Version;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::{TokioExecutor, TokioIo};
use monet::{
    Request, Router, Server, ShutdownHandle,
    router::{get, post},
};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName},
};

/// A self-signed certificate for `localhost`, the same for every test.
static CERT: LazyLock<(CertificateDer<'static>, Vec<u8>)> = LazyLock::new(|| {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    (
        certified.cert.der().clone(),
        certified.signing_key.serialize_der(),
    )
});

fn server_config() -> ServerConfig {
    let (cert, key) = CERT.clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key));
    ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap()
}

/// A client that trusts the test certificate and offers the protocols `alpn` during the handshake.
fn client_config(alpn: &[&[u8]]) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(CERT.0.clone()).unwrap();
    let mut config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    Arc::new(config)
}

/// Lets a handler wait until a test opens the gate.
struct Gate {
    open: Mutex<Option<oneshot::Sender<()>>>,
    opened: Mutex<Option<oneshot::Receiver<()>>>,
}

impl Gate {
    fn new() -> Self {
        let (tx, rx) = oneshot::channel();
        Self {
            open: Mutex::new(Some(tx)),
            opened: Mutex::new(Some(rx)),
        }
    }

    fn open(&self) {
        let _ = self.open.lock().unwrap().take().unwrap().send(());
    }

    async fn wait(&self) {
        let opened = self.opened.lock().unwrap().take().unwrap();
        let _ = opened.await;
    }
}

static CONCURRENT: LazyLock<Gate> = LazyLock::new(Gate::new);
static DRAINING: LazyLock<Gate> = LazyLock::new(Gate::new);
static BUSY: LazyLock<Gate> = LazyLock::new(Gate::new);

async fn hello(req: Request) -> String {
    format!(
        "{:?} from {:?}",
        req.version(),
        req.peer_addr().map(|addr| addr.ip())
    )
}

async fn is_tls(req: Request) -> String {
    format!("tls: {}", req.is_tls())
}

fn router() -> Router {
    Router::new()
        .at("/", get(hello))
        .at("/tls", get(is_tls))
        .at(
            "/concurrent/wait",
            get(async |_: Request| {
                CONCURRENT.wait().await;
                "waited"
            }),
        )
        .at(
            "/concurrent/open",
            get(async |_: Request| {
                CONCURRENT.open();
                "opened"
            }),
        )
        .at(
            "/twice",
            post(async |req: Request| {
                let body = req.into_bytes().await.unwrap();
                [&body[..], &body[..]].concat()
            }),
        )
        .at(
            "/busy",
            get(async |_: Request| {
                BUSY.wait().await;
                "done"
            }),
        )
        .at(
            "/draining",
            get(async |_: Request| {
                DRAINING.wait().await;
                "finished"
            }),
        )
}

/// Runs a server, and returns its handle and a channel that receives once `run` returns.
fn serve(
    server: impl FnOnce(Server<fn() -> Router>) -> Server<fn() -> Router, monet::test_util::Bound>,
) -> (ShutdownHandle, mpsc::Receiver<()>) {
    let server = server(Server::new(router as fn() -> Router))
        .workers(1)
        .disable_signal();
    let shutdown = server.shutdown_handle();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        server.run();
        let _ = tx.send(());
    });
    (shutdown, rx)
}

fn stop(shutdown: &ShutdownHandle, stopped: &mpsc::Receiver<()>) {
    shutdown.trigger();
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

/// A connection that speaks the protocol that the handshake picked.
enum Client {
    Http1(hyper::client::conn::http1::SendRequest<Full<Bytes>>),
    Http2(hyper::client::conn::http2::SendRequest<Full<Bytes>>),
}

impl Client {
    /// Connects with TLS, offering the protocols `alpn`, inside a tokio runtime.
    async fn connect(port: u16, alpn: &[&[u8]]) -> Self {
        Self::connect_watched(port, alpn).await.0
    }

    /// Connects like `connect`, and also returns a task that ends when the connection closes.
    async fn connect_watched(port: u16, alpn: &[&[u8]]) -> (Self, tokio::task::JoinHandle<()>) {
        let stream = connect(port);
        stream.set_nonblocking(true).unwrap();
        let stream = tokio::net::TcpStream::from_std(stream).unwrap();
        let connector = tokio_rustls::TlsConnector::from(client_config(alpn));
        let name = ServerName::try_from("localhost").unwrap();
        let stream = connector.connect(name, stream).await.unwrap();
        let h2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
        let io = TokioIo::new(stream);
        if h2 {
            let (send, conn) = hyper::client::conn::http2::handshake(TokioExecutor::new(), io)
                .await
                .unwrap();
            let closed = tokio::spawn(async move {
                let _ = conn.await;
            });
            (Self::Http2(send), closed)
        } else {
            let (send, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
            let closed = tokio::spawn(async move {
                let _ = conn.await;
            });
            (Self::Http1(send), closed)
        }
    }

    /// Another handle on the same HTTP/2 connection, to send requests side by side.
    fn another_stream(&self) -> Self {
        match self {
            Self::Http2(send) => Self::Http2(send.clone()),
            Self::Http1(_) => panic!("an HTTP/1 connection sends one request at a time"),
        }
    }

    /// Sends `GET path`, and returns the version and the body of the response.
    async fn get(&mut self, path: &str) -> (Version, String) {
        let (version, body) = self.send(http::Method::GET, path, Bytes::new()).await;
        (version, String::from_utf8(body.to_vec()).unwrap())
    }

    /// Sends a request with `body`, and returns the version and the body of the response.
    async fn send(&mut self, method: http::Method, path: &str, body: Bytes) -> (Version, Bytes) {
        let response = match self {
            Self::Http1(send) => {
                let req = hyper::Request::builder().method(method).uri(path);
                let req = req.header("host", "localhost").body(Full::new(body));
                send.send_request(req.unwrap()).await.unwrap()
            }
            Self::Http2(send) => {
                let uri = format!("https://localhost{path}");
                let req = hyper::Request::builder().method(method).uri(uri);
                send.send_request(req.body(Full::new(body)).unwrap())
                    .await
                    .unwrap()
            }
        };
        let version = response.version();
        (
            version,
            response.into_body().collect().await.unwrap().to_bytes(),
        )
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

const H2: &[u8] = b"h2";
const HTTP1: &[u8] = b"http/1.1";

#[test]
fn a_client_that_offers_http2_gets_http2() {
    let (shutdown, stopped) =
        serve(|server| server.bind_tls(("127.0.0.1", 39676), server_config()));
    block_on(async {
        let mut client = Client::connect(39676, &[H2, HTTP1]).await;
        let (version, body) = client.get("/").await;
        assert_eq!(version, Version::HTTP_2);
        assert_eq!(body, "HTTP/2.0 from Some(127.0.0.1)");
    });
    stop(&shutdown, &stopped);
}

#[test]
fn a_client_that_offers_only_http1_gets_http1() {
    let (shutdown, stopped) =
        serve(|server| server.bind_tls(("127.0.0.1", 39677), server_config()));
    block_on(async {
        for alpn in [&[HTTP1][..], &[]] {
            let mut client = Client::connect(39677, alpn).await;
            let (version, body) = client.get("/").await;
            assert_eq!(version, Version::HTTP_11);
            assert_eq!(body, "HTTP/1.1 from Some(127.0.0.1)");
            // The connection is kept alive for the next request.
            assert_eq!(client.get("/").await.0, Version::HTTP_11);
        }
    });
    stop(&shutdown, &stopped);
}

#[test]
fn the_protocols_that_the_config_lists_are_kept() {
    let mut config = server_config();
    config.alpn_protocols = vec![HTTP1.to_vec()];
    let (shutdown, stopped) = serve(|server| server.bind_tls(("127.0.0.1", 39678), config));
    block_on(async {
        let mut client = Client::connect(39678, &[H2, HTTP1]).await;
        assert_eq!(client.get("/").await.0, Version::HTTP_11);
    });
    stop(&shutdown, &stopped);
}

#[test]
fn an_http2_connection_serves_its_requests_side_by_side() {
    let (shutdown, stopped) =
        serve(|server| server.bind_tls(("127.0.0.1", 39679), server_config()));
    block_on(async {
        let mut client = Client::connect(39679, &[H2]).await;
        let mut other = client.another_stream();
        // The first request waits for the second, on the same connection and the only worker.
        let waiting = tokio::spawn(async move { client.get("/concurrent/wait").await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(other.get("/concurrent/open").await.1, "opened");
        let waited = tokio::time::timeout(Duration::from_secs(5), waiting).await;
        assert_eq!(
            waited.expect("the first request didn't finish").unwrap().1,
            "waited"
        );
    });
    stop(&shutdown, &stopped);
}

#[test]
fn a_server_serves_https_and_plain_http_together() {
    let (shutdown, stopped) = serve(|server| {
        server
            .bind(("127.0.0.1", 39680))
            .bind_tls(("127.0.0.1", 39681), server_config())
    });
    let mut plain = connect(39680);
    plain
        .write_all(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    plain.read_to_string(&mut response).unwrap();
    assert!(
        response.ends_with("HTTP/1.1 from Some(127.0.0.1)"),
        "{response}"
    );
    block_on(async {
        let mut client = Client::connect(39681, &[H2, HTTP1]).await;
        assert_eq!(client.get("/").await.0, Version::HTTP_2);
    });
    stop(&shutdown, &stopped);
}

#[test]
fn a_failed_handshake_closes_only_its_own_connection() {
    let (shutdown, stopped) =
        serve(|server| server.bind_tls(("127.0.0.1", 39682), server_config()));
    let mut plain = connect(39682);
    plain
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    plain
        .write_all(b"GET / HTTP/1.1\r\nHost: t\r\n\r\n")
        .unwrap();
    let mut response = Vec::new();
    // The server closes the connection, perhaps after a TLS alert, without an HTTP response.
    let _ = plain.read_to_end(&mut response);
    assert!(!String::from_utf8_lossy(&response).contains("HTTP/1.1"));
    block_on(async {
        let mut client = Client::connect(39682, &[H2]).await;
        assert_eq!(client.get("/").await.0, Version::HTTP_2);
    });
    stop(&shutdown, &stopped);
}

#[test]
fn a_handshake_that_takes_too_long_is_dropped() {
    let (shutdown, stopped) = serve(|server| {
        server
            .bind_tls(("127.0.0.1", 39683), server_config())
            .header_read_timeout(Duration::from_millis(200))
    });
    let mut silent = connect(39683);
    silent
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let start = Instant::now();
    let read = silent.read(&mut [0; 16]);
    assert!(matches!(read, Ok(0)), "{read:?}");
    assert!(start.elapsed() < Duration::from_secs(4));
    stop(&shutdown, &stopped);
}

#[test]
fn a_draining_server_finishes_an_http2_request_in_flight() {
    let (shutdown, stopped) =
        serve(|server| server.bind_tls(("127.0.0.1", 39684), server_config()));
    block_on(async {
        let mut client = Client::connect(39684, &[H2]).await;
        let in_flight = tokio::spawn(async move { client.get("/draining").await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        shutdown.trigger();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!in_flight.is_finished());
        DRAINING.open();
        let finished = tokio::time::timeout(Duration::from_secs(5), in_flight).await;
        assert_eq!(
            finished.expect("the request didn't finish").unwrap(),
            (Version::HTTP_2, "finished".to_owned())
        );
    });
    stopped
        .recv_timeout(Duration::from_secs(5))
        .expect("`run` didn't return");
}

#[test]
fn an_http2_body_larger_than_the_flow_control_window_goes_through_both_ways() {
    let (shutdown, stopped) =
        serve(|server| server.bind_tls(("127.0.0.1", 39687), server_config()));
    block_on(async {
        let mut client = Client::connect(39687, &[H2]).await;
        // hyper's HTTP/2 windows start at 64 KiB, so both bodies wait for the other side to read.
        let body: Bytes = (0..1 << 20)
            .map(|i| (i % 251) as u8)
            .collect::<Vec<_>>()
            .into();
        let (version, twice) = client
            .send(http::Method::POST, "/twice", body.clone())
            .await;
        assert_eq!(version, Version::HTTP_2);
        assert_eq!(twice.len(), 2 << 20);
        assert!(twice[..1 << 20] == body[..] && twice[1 << 20..] == body[..]);
    });
    stop(&shutdown, &stopped);
}

#[test]
fn a_stop_doesnt_wait_for_a_handshake_that_hasnt_finished() {
    // The handshake may take the default 30 seconds, and the stop must not wait for it.
    let (shutdown, stopped) =
        serve(|server| server.bind_tls(("127.0.0.1", 39689), server_config()));
    let _silent = connect(39689);
    // Let the worker take the connection and start the handshake.
    thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    stop(&shutdown, &stopped);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn an_http2_connection_with_no_request_in_flight_is_closed_after_the_time_limit() {
    let (shutdown, stopped) = serve(|server| {
        server
            .bind_tls(("127.0.0.1", 39690), server_config())
            .header_read_timeout(Duration::from_millis(300))
    });
    block_on(async {
        let (mut client, closed) = Client::connect_watched(39690, &[H2]).await;
        assert_eq!(client.get("/").await.0, Version::HTTP_2);
        let closed = tokio::time::timeout(Duration::from_secs(3), closed).await;
        assert!(closed.is_ok(), "the idle connection is still open");
    });
    stop(&shutdown, &stopped);
}

#[test]
fn an_http2_connection_with_a_request_in_flight_stays_open() {
    let (shutdown, stopped) = serve(|server| {
        server
            .bind_tls(("127.0.0.1", 39691), server_config())
            .header_read_timeout(Duration::from_millis(200))
    });
    block_on(async {
        let (mut client, closed) = Client::connect_watched(39691, &[H2]).await;
        let mut other = client.another_stream();
        let busy = tokio::spawn(async move { client.get("/busy").await });
        // The request takes three times the limit. The connection stays open meanwhile, and keeps
        // taking new requests, so it hasn't sent GOAWAY either.
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(
            !closed.is_finished(),
            "the connection closed under a request"
        );
        assert_eq!(other.get("/").await.0, Version::HTTP_2);
        BUSY.open();
        assert_eq!(busy.await.unwrap(), (Version::HTTP_2, "done".to_owned()));
        // Once idle again, it closes.
        let closed = tokio::time::timeout(Duration::from_secs(3), closed).await;
        assert!(closed.is_ok(), "the idle connection is still open");
    });
    stop(&shutdown, &stopped);
}

#[test]
fn a_request_knows_whether_it_came_over_tls() {
    let (shutdown, stopped) = serve(|server| {
        server
            .bind(("127.0.0.1", 39696))
            .bind_tls(("127.0.0.1", 39697), server_config())
    });
    let mut plain = connect(39696);
    plain
        .write_all(b"GET /tls HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    plain.read_to_string(&mut response).unwrap();
    assert!(response.ends_with("tls: false"), "{response}");
    block_on(async {
        for alpn in [H2, HTTP1] {
            let mut client = Client::connect(39697, &[alpn]).await;
            assert_eq!(client.get("/tls").await.1, "tls: true");
        }
    });
    stop(&shutdown, &stopped);
}
