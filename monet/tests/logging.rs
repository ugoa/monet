//! What the server logs. Each test file is a process of its own, so this one can install the
//! global subscriber that captures the server's logs.

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use monet::{Request, Router, Server, body::Body, get};
use tracing_subscriber::fmt::MakeWriter;

static LOGS: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct Capture;

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        LOGS.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = Capture;

    fn make_writer(&'a self) -> Self::Writer {
        Capture
    }
}

fn capture_logs() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        tracing_subscriber::fmt()
            .with_writer(Capture)
            .with_ansi(false)
            .init();
    });
}

/// Waits until the captured logs contain `text`, and returns them.
fn wait_for_log(text: &str) -> String {
    let start = Instant::now();
    loop {
        let logs = String::from_utf8_lossy(&LOGS.lock().unwrap()).into_owned();
        if logs.contains(text) || start.elapsed() > Duration::from_secs(5) {
            return logs;
        }
        thread::sleep(Duration::from_millis(20));
    }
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

#[test]
fn a_panic_in_a_response_body_is_logged() {
    capture_logs();
    async fn panicking_body(_req: Request) -> Body {
        let stream = futures_util::stream::poll_fn(
            |_| -> std::task::Poll<Option<Result<&'static str, std::io::Error>>> {
                panic!("the body broke")
            },
        );
        Body::from_stream(stream)
    }
    thread::spawn(|| {
        Server::new(|| Router::new().at("/", get(panicking_body)))
            .bind(("127.0.0.1", 39688))
            .workers(1)
            .disable_signals()
            .run()
    });
    let mut stream = connect(39688);
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: t\r\n\r\n")
        .unwrap();
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);

    let logs = wait_for_log("the body broke");
    assert!(
        logs.contains("a connection panicked, outside a handler: the body broke"),
        "{logs}"
    );
}
