//! SIGINT and SIGTERM. A separate test binary, so that the signals reach no other test's server.
#![cfg(unix)]

use std::{
    future::pending,
    io::{Read, Write},
    net::TcpStream,
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use monet::{Request, Router, Server, get};

const PORT: u16 = 39651;

async fn ok(_req: Request) -> &'static str {
    "ok"
}

async fn forever(_req: Request) -> &'static str {
    pending::<()>().await;
    ""
}

fn connect() -> TcpStream {
    let start = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", PORT)) {
            Ok(stream) => return stream,
            Err(_) if start.elapsed() < Duration::from_secs(5) => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) => panic!("cannot connect: {e}"),
        }
    }
}

fn request(path: &str, close: bool) -> TcpStream {
    let mut stream = connect();
    let connection = if close { "close" } else { "keep-alive" };
    let request = format!("GET {path} HTTP/1.1\r\nHost: t\r\nConnection: {connection}\r\n\r\n");
    stream.write_all(request.as_bytes()).unwrap();
    stream
}

fn signal(name: &str) {
    let status = Command::new("kill")
        .args([&format!("-{name}"), &std::process::id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn the_first_signal_drains_and_the_second_stops_now() {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        Server::new(|| Router::new().at("/", get(ok)).at("/forever", get(forever)))
            .bind(("127.0.0.1", PORT))
            .workers(1)
            .run();
        let _ = tx.send(());
    });

    // A response means that the server accepts, so its signal handler is installed.
    let mut response = String::new();
    request("/", true).read_to_string(&mut response).unwrap();
    assert!(response.ends_with("ok"), "{response}");

    let _busy = request("/forever", false);
    thread::sleep(Duration::from_millis(100));

    signal("INT");
    assert!(
        rx.recv_timeout(Duration::from_millis(500)).is_err(),
        "stopped without waiting for the request in flight"
    );

    signal("TERM");
    rx.recv_timeout(Duration::from_secs(2))
        .expect("the second signal didn't stop the server");
}
