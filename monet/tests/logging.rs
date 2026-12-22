//! What the server logs. Each test file is a process of its own, so this one can install the
//! global subscriber that captures the server's logs.

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use monet::{Body, Request, Router, Server, router::get, test_util::TestClient};
use tracing_subscriber::fmt::{MakeWriter, format::FmtSpan};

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
            .with_span_events(FmtSpan::CLOSE)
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
        let stream = monet::stream::poll_fn(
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
            .disable_signal()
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

#[test]
fn a_5xx_rejection_is_logged_as_an_error_while_a_4xx_stays_quiet() {
    capture_logs();
    async fn id(req: Request) -> Result<String, monet::error::PathError> {
        Ok(req.path::<u32>()?.0.to_string())
    }
    let client = TestClient::new(
        Router::new()
            .at("/users/{id}", get(id))
            .at("/none", get(id)),
    );
    monet::block_on(async {
        assert_eq!(client.get("/users/abc").await.status(), 400);
        assert_eq!(client.get("/none").await.status(), 500);
    });

    let logs = wait_for_log("ERROR monet::rejection");
    assert!(logs.contains("status=500"), "{logs}");
    assert!(!logs.contains("status=400"), "{logs}");
}

#[test]
fn each_request_is_logged_without_its_query() {
    capture_logs();
    async fn crash(_req: Request) -> &'static str {
        panic!("the handler broke")
    }
    thread::spawn(|| {
        Server::new(|| {
            Router::new()
                .at("/", get(|_req: Request| async { "home" }))
                .at("/crash", get(crash))
        })
        .bind(("127.0.0.1", 39689))
        .workers(1)
        .disable_signal()
        .run()
    });
    for path in ["/?token=secret", "/nowhere", "/crash?token=secret"] {
        let mut stream = connect(39689);
        let request = format!("GET {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        let _ = stream.read_to_end(&mut Vec::new());
    }

    let logs = wait_for_log("GET /crash 500");
    for line in ["GET / 200", "GET /nowhere 404", "GET /crash 500"] {
        assert!(logs.contains(&format!("monet::request: {line} ")), "{logs}");
    }
    assert!(!logs.contains("secret"), "{logs}");
}

#[test]
fn every_line_of_a_request_carries_its_span() {
    capture_logs();
    async fn order(req: Request) -> &'static str {
        tracing::info!("before the pause");
        monet::rt::time::sleep(Duration::from_millis(200)).await;
        tracing::info!("after the pause");
        if req.uri().path() == "/orders/2" {
            panic!("the order broke")
        }
        "order"
    }
    thread::spawn(|| {
        Server::new(|| Router::new().at("/orders/{id}", get(order)))
            .bind(("127.0.0.1", 39706))
            .workers(1)
            .disable_signal()
            .run()
    });
    // Both requests are open on the one worker at the same time, so their lines mix.
    let streams = ["/orders/1?token=hidden", "/orders/2"].map(|path| {
        let mut stream = connect(39706);
        let request = format!("GET {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        stream
    });
    for mut stream in streams {
        let _ = stream.read_to_end(&mut Vec::new());
    }

    wait_for_log("path=/orders/1 status=200}");
    let logs = wait_for_log("path=/orders/2 status=500}");
    let lines_of = |path: &str| -> Vec<&str> {
        let path = format!("path={path}");
        logs.lines().filter(|line| line.contains(&path)).collect()
    };
    let id_of = |line: &str| -> String {
        let (_, rest) = line.split_once("request{id=0-").expect(line);
        rest.split_once(" method=GET ").expect(line).0.to_owned()
    };
    let (first, second) = (lines_of("/orders/1"), lines_of("/orders/2"));
    for (lines, messages) in [
        (
            &first,
            vec!["before the pause", "after the pause", "GET /orders/1 200"],
        ),
        (
            &second,
            vec![
                "before the pause",
                "after the pause",
                "a handler panicked",
                "GET /orders/2 500",
            ],
        ),
    ] {
        for message in messages {
            assert!(lines.iter().any(|line| line.contains(message)), "{logs}");
        }
        assert!(
            lines.iter().all(|line| id_of(line) == id_of(lines[0])),
            "{logs}"
        );
    }
    assert_ne!(id_of(first[0]), id_of(second[0]));
    assert!(!logs.contains("hidden"), "{logs}");
}

#[test]
fn the_server_logs_when_it_starts_and_stops() {
    capture_logs();
    let server = Server::new(|| Router::new().at("/", get(|_req: Request| async { "home" })))
        .bind(("127.0.0.1", 39690))
        .workers(1)
        .disable_signal();
    let control = server.control();
    let running = thread::spawn(|| server.run());
    let mut stream = connect(39690);
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
        .unwrap();
    let _ = stream.read_to_end(&mut Vec::new());
    control.trigger_shutdown();
    running.join().unwrap();

    let logs = wait_for_log("monet::server: stopped\n");
    let lines = [
        "monet::server: listening on http://127.0.0.1:39690\n",
        "monet::server: started 1 worker(s) on ",
        "monet::server: stopped accepting connections; waiting up to 30s",
        "monet::server: stopped\n",
    ];
    let mut rest = logs.as_str();
    for line in lines {
        let at = rest
            .find(line)
            .unwrap_or_else(|| panic!("no {line:?} in order:\n{logs}"));
        rest = &rest[at + line.len()..];
    }
}

#[test]
fn server_and_worker_tasks_are_logged_with_where_they_were_started() {
    capture_logs();
    async fn start_tasks(_req: Request, worker: &monet::Worker) -> &'static str {
        worker.spawn(async || {});
        worker.spawn(async || panic!("the task broke"));
        "started"
    }
    let server = Server::new(|| Router::new().at("/", get(start_tasks)))
        .bind(("127.0.0.1", 39691))
        .workers(1)
        .disable_signal()
        .spawn(async || {});
    let control = server.control();
    let running = thread::spawn(|| server.run());
    let mut stream = connect(39691);
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
        .unwrap();
    let _ = stream.read_to_end(&mut Vec::new());
    wait_for_log("the task broke");
    control.trigger_shutdown();
    running.join().unwrap();

    let logs = wait_for_log("server task finished");
    let location = "at=monet/tests/logging.rs:";
    for message in [
        "INFO monet::server::task: server task started ",
        "INFO monet::server::task: server task finished in ",
        "INFO monet::worker::task: task 1 started ",
        "INFO monet::worker::task: task 1 finished in ",
        "ERROR monet::worker::task: task 2 panicked: the task broke ",
    ] {
        let line = logs.lines().find(|line| line.contains(message));
        assert!(
            line.is_some_and(|line| line.contains(location)),
            "no {message:?} with its location in:\n{logs}"
        );
    }
}

#[cfg(feature = "grpc")]
#[test]
fn a_grpc_call_that_ends_early_logs_its_status() {
    capture_logs();
    async fn slow(_req: Request) -> &'static str {
        monet::rt::time::sleep(Duration::from_secs(5)).await;
        "too late"
    }
    async fn refuse(_req: Request) -> monet::grpc::Status {
        monet::grpc::Status::new(monet::grpc::Code::NotFound, "no such thing")
    }
    thread::spawn(|| {
        Server::new(|| {
            Router::new()
                .at("/test.Grpc/Slow", monet::router::post(slow))
                .at("/test.Grpc/Refuse", monet::router::post(refuse))
        })
        .bind(("127.0.0.1", 39705))
        .workers(1)
        .disable_signal()
        .run()
    });
    for path in ["/test.Grpc/Slow", "/test.Grpc/Refuse"] {
        let mut stream = connect(39705);
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: t\r\nContent-Type: application/grpc\r\n\
             Grpc-Timeout: 20m\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).unwrap();
        let _ = stream.read_to_end(&mut Vec::new());
    }

    let logs = wait_for_log("/test.Grpc/Refuse 200");
    for line in [
        "POST /test.Grpc/Slow 200 grpc-status=4",
        "POST /test.Grpc/Refuse 200 grpc-status=5",
    ] {
        assert!(logs.contains(&format!("monet::request: {line} ")), "{logs}");
    }
}
