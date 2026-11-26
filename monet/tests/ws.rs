#![cfg(feature = "ws")]

use std::{
    io::{Read, Write},
    net::TcpStream,
    rc::Rc,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use monet::{
    Request, Response, Router, Server, ShutdownHandle, get,
    response::Result,
    websocket::{CloseCode, CloseFrame, Message},
};
use tungstenite::{ClientRequestBuilder, client::IntoClientRequest};

async fn echo(req: Request) -> Result<Response> {
    let greeting = Rc::new("hello");
    Ok(req.into_websocket()?.on_upgrade(async move |mut socket| {
        socket.send(Message::text(*greeting)).await.unwrap();
        while let Some(Ok(msg)) = socket.recv().await {
            match msg {
                Message::Text(_) | Message::Binary(_) => socket.send(msg).await.unwrap(),
                Message::Close(_) => break,
                _ => {}
            }
        }
    }))
}

async fn chat(req: Request) -> Result<Response> {
    let ws = req.into_websocket()?.protocols(["chat", "superchat"]);
    Ok(ws.on_upgrade(async |mut socket| {
        let chosen = socket.protocol().map(|p| p.to_str().unwrap().to_owned());
        let text = chosen.unwrap_or_else(|| "none".to_owned());
        socket.send(Message::text(text)).await.unwrap();
        let _ = socket.close(None).await;
    }))
}

async fn split(req: Request) -> Result<Response> {
    Ok(req.into_websocket()?.on_upgrade(async |socket| {
        let (sink, stream) = socket.split();
        let upper = stream.filter_map(async |msg| match msg {
            Ok(Message::Text(text)) => Some(Ok(Message::text(text.to_uppercase()))),
            _ => None,
        });
        let _ = upper.forward(sink).await;
    }))
}

async fn panics(req: Request) -> Result<Response> {
    Ok(req
        .into_websocket()?
        .on_upgrade(async |_socket| panic!("the socket handler panicked")))
}

async fn stays_open(req: Request, shutdown: &ShutdownHandle) -> Result<Response> {
    let stopping = shutdown.started();
    Ok(req.into_websocket()?.on_upgrade(async move |mut socket| {
        socket.send(Message::text("open")).await.unwrap();
        stopping.await;
        let frame = CloseFrame {
            code: CloseCode::Away,
            reason: "the server is stopping".into(),
        };
        let _ = socket.close(Some(frame)).await;
        while socket.recv().await.is_some() {}
    }))
}

async fn plain(_req: Request) -> &'static str {
    "plain"
}

fn serve(port: u16) {
    thread::spawn(move || {
        Server::new(|| {
            Router::new()
                .at("/echo", get(echo))
                .at("/chat", get(chat))
                .at("/split", get(split))
                .at("/panics", get(panics))
                .at("/plain", get(plain))
        })
        .bind(("127.0.0.1", port))
        .workers(1)
        .disable_signals()
        .run()
    });
}

fn connect(port: u16) -> TcpStream {
    let start = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                return stream;
            }
            Err(_) if start.elapsed() < Duration::from_secs(5) => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) => panic!("cannot connect: {e}"),
        }
    }
}

/// Sends `request` on a new connection, and reads one response with a `Content-Length` body.
fn raw(port: u16, request: &str) -> String {
    let mut stream = connect(port);
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = Vec::new();
    let mut buf = [0; 1024];
    loop {
        let n = stream.read(&mut buf).unwrap();
        response.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&response).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")?
                        .parse()
                        .ok()
                })
                .unwrap_or(0);
            if n == 0 || body.len() >= length {
                return text;
            }
        }
        assert!(
            n > 0,
            "the connection closed before a full response: {text}"
        );
    }
}

#[test]
fn a_websocket_echoes_text_and_binary_and_closes_cleanly() {
    serve(39661);
    let url = "ws://127.0.0.1:39661/echo";
    let (mut socket, resp) = tungstenite::client(url, connect(39661)).unwrap();
    assert_eq!(resp.status(), 101);

    assert_eq!(socket.read().unwrap(), Message::text("hello"));
    socket.send(Message::text("ping?")).unwrap();
    assert_eq!(socket.read().unwrap(), Message::text("ping?"));
    socket.send(Message::binary(vec![1, 2, 3])).unwrap();
    assert_eq!(socket.read().unwrap(), Message::binary(vec![1, 2, 3]));

    socket
        .close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "bye".into(),
        }))
        .unwrap();
    loop {
        match socket.read() {
            Ok(Message::Close(_)) => continue,
            Err(tungstenite::Error::ConnectionClosed) => break,
            other => panic!("expected the close handshake to finish, got {other:?}"),
        }
    }
}

#[test]
fn the_first_offered_subprotocol_that_the_server_speaks_is_chosen() {
    serve(39662);
    let request = ClientRequestBuilder::new("ws://127.0.0.1:39662/chat".parse().unwrap())
        .with_sub_protocol("superchat")
        .with_sub_protocol("chat");
    let (mut socket, resp) = tungstenite::client(request, connect(39662)).unwrap();
    assert_eq!(resp.headers()["sec-websocket-protocol"], "superchat");
    assert_eq!(socket.read().unwrap(), Message::text("superchat"));

    let request = "ws://127.0.0.1:39662/chat".into_client_request().unwrap();
    let (mut socket, resp) = tungstenite::client(request, connect(39662)).unwrap();
    assert!(!resp.headers().contains_key("sec-websocket-protocol"));
    assert_eq!(socket.read().unwrap(), Message::text("none"));
}

#[test]
fn a_close_that_the_server_starts_finishes_cleanly() {
    serve(39667);
    let (mut socket, _) = tungstenite::client("ws://127.0.0.1:39667/chat", connect(39667)).unwrap();
    assert_eq!(socket.read().unwrap(), Message::text("none"));
    assert!(matches!(socket.read().unwrap(), Message::Close(_)));
    assert!(matches!(
        socket.read(),
        Err(tungstenite::Error::ConnectionClosed)
    ));
}

#[test]
fn a_split_socket_reads_and_writes_through_its_halves() {
    serve(39668);
    let (mut socket, _) =
        tungstenite::client("ws://127.0.0.1:39668/split", connect(39668)).unwrap();
    socket.send(Message::text("shout")).unwrap();
    assert_eq!(socket.read().unwrap(), Message::text("SHOUT"));
    socket.close(None).unwrap();
    loop {
        match socket.read() {
            Ok(_) => continue,
            Err(tungstenite::Error::ConnectionClosed) => break,
            Err(e) => panic!("expected the close handshake to finish, got {e:?}"),
        }
    }
}

#[test]
fn a_request_that_is_not_a_handshake_is_rejected() {
    serve(39663);
    let response = raw(
        39663,
        "GET /echo HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n",
    );
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    assert!(response.contains("Upgrade: websocket"), "{response}");

    let response = raw(
        39663,
        "GET /echo HTTP/1.1\r\nHost: t\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 8\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
    );
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    assert!(response.contains("sec-websocket-version: 13"), "{response}");
}

#[test]
fn an_http_1_0_request_cannot_be_upgraded() {
    serve(39664);
    let response = raw(
        39664,
        "GET /echo HTTP/1.0\r\nHost: t\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
    );
    assert!(response.starts_with("HTTP/1.0 426"), "{response}");
}

#[test]
fn a_panicking_socket_handler_closes_its_connection_and_the_worker_keeps_serving() {
    serve(39665);
    let (mut socket, _) =
        tungstenite::client("ws://127.0.0.1:39665/panics", connect(39665)).unwrap();
    assert!(socket.read().is_err());

    let response = raw(
        39665,
        "GET /plain HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n",
    );
    assert!(response.ends_with("plain"), "{response}");
}

#[test]
fn plain_requests_on_the_same_connection_still_work_before_an_upgrade() {
    serve(39666);
    let mut stream = connect(39666);
    stream
        .write_all(b"GET /plain HTTP/1.1\r\nHost: t\r\n\r\n")
        .unwrap();
    let mut buf = [0; 512];
    let n = stream.read(&mut buf).unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).ends_with("plain"));

    let (mut socket, _) = tungstenite::client("ws://127.0.0.1:39666/echo", stream).unwrap();
    assert_eq!(socket.read().unwrap(), Message::text("hello"));
}

#[test]
fn an_open_socket_can_close_itself_when_the_server_stops() {
    let server = Server::new(|| Router::new().at("/", get(stays_open)))
        .bind(("127.0.0.1", 39669))
        .workers(1)
        .shutdown_timeout(Duration::from_secs(10))
        .disable_signals();
    let shutdown = server.shutdown_handle();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        server.run();
        let _ = tx.send(());
    });

    let (mut socket, _) = tungstenite::client("ws://127.0.0.1:39669/", connect(39669)).unwrap();
    assert_eq!(socket.read().unwrap(), Message::text("open"));
    let start = Instant::now();
    shutdown.start();

    let Message::Close(Some(frame)) = socket.read().unwrap() else {
        panic!("expected a close frame");
    };
    assert_eq!(frame.code, CloseCode::Away);
    assert!(matches!(
        socket.read(),
        Err(tungstenite::Error::ConnectionClosed)
    ));
    rx.recv_timeout(Duration::from_secs(5))
        .expect("`run` didn't return");
    assert!(start.elapsed() < Duration::from_secs(2));
}
