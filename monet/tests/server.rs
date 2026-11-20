//! The server: what a factory may return, how connections are accepted, and how it stops.

use monet::{IntoApp, Router, States, server::AppFactory};

struct Config(&'static str);

fn states() -> States {
    States::new().add(Config("monet"))
}

#[test]
fn a_router_alone_is_an_app_without_states() {
    let (_, states) = Router::new().into_app();
    assert!(states.is_empty());
}

#[test]
fn router_and_states_are_an_app_in_either_order() {
    let (_, router_first) = (Router::new(), states()).into_app();
    let (_, states_first) = (states(), Router::new()).into_app();

    assert_eq!(router_first.expect::<Config>().0, "monet");
    assert_eq!(states_first.expect::<Config>().0, "monet");
}

#[test]
fn a_factory_may_return_either_order() {
    fn build<M>(factory: impl AppFactory<M>) -> States {
        let app = monet::block_on(factory.build());
        app.into_app().1
    }

    assert_eq!(build(|| (Router::new(), states())).len(), 1);
    assert_eq!(build(|| (states(), Router::new())).len(), 1);
    assert_eq!(build(async || (states(), Router::new())).len(), 1);
}

mod accepting {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use monet::{Request, Router, Server, States, get};

    async fn who(_req: Request) -> String {
        format!("{:?}", thread::current().id())
    }

    fn serve(port: u16, workers: usize) {
        thread::spawn(move || {
            Server::new(|| Router::new().at("/", get(who)))
                .bind(("127.0.0.1", port))
                .workers(workers)
                .disable_signals()
                .run()
        });
    }

    pub(super) fn connect(port: u16) -> TcpStream {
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

    /// Sends a request on `stream` and returns the body. The server closes the connection.
    pub(super) fn get_and_close(mut stream: TcpStream) -> String {
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response.split("\r\n\r\n").nth(1).unwrap().to_owned()
    }

    #[test]
    fn connections_go_to_the_workers_in_turn() {
        serve(39601, 2);
        let ids: Vec<String> = (0..4).map(|_| get_and_close(connect(39601))).collect();

        assert_ne!(ids[0], ids[1]);
        assert_eq!(ids[0], ids[2]);
        assert_eq!(ids[1], ids[3]);
    }

    #[test]
    fn run_returns_when_a_worker_fails_to_start() {
        struct Missing;
        async fn needs(_req: Request, _m: &Missing) -> &'static str {
            ""
        }

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = std::panic::catch_unwind(|| {
                Server::new(|| (Router::new().at("/", get(needs)), States::new()))
                    .bind(("127.0.0.1", 39603))
                    .workers(2)
                    .disable_signals()
                    .run()
            });
            tx.send(result.is_err()).unwrap();
        });

        let panicked = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("`run` hung");
        assert!(panicked);
    }
}

mod stopping {
    use std::{
        future::pending,
        io::{Read, Write},
        net::TcpStream,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant},
    };

    use super::accepting::{connect, get_and_close};
    use monet::{Request, Router, Server, ServerHandle, get, rt::time::sleep};

    async fn ok(_req: Request) -> &'static str {
        "ok"
    }

    async fn slow(_req: Request) -> &'static str {
        sleep(Duration::from_millis(300)).await;
        "slow done"
    }

    async fn quit(_req: Request, server: &ServerHandle) -> &'static str {
        server.stop();
        "bye"
    }

    static WATCH_DONE: AtomicBool = AtomicBool::new(false);

    /// Spawns a job that waits for the server to drain.
    async fn watch(_req: Request) -> &'static str {
        monet::spawn(async |server: &ServerHandle| {
            server.draining().await;
            WATCH_DONE.store(true, Ordering::SeqCst);
        });
        "watching"
    }

    /// Spawns a job that stops the server.
    async fn stop_later(_req: Request) -> &'static str {
        monet::spawn(async |server: &ServerHandle| {
            sleep(Duration::from_millis(100)).await;
            server.stop();
        });
        "stopping soon"
    }

    fn router() -> Router {
        Router::new()
            .at("/", get(ok))
            .at("/slow", get(slow))
            .at("/quit", get(quit))
            .at("/watch", get(watch))
            .at("/stop-later", get(stop_later))
    }

    /// Runs a server on `port`. The receiver gets a message when `run` returns.
    fn serve(
        port: u16,
        build: impl FnOnce(Server<fn() -> Router>) -> Server<fn() -> Router>,
    ) -> (ServerHandle, mpsc::Receiver<()>) {
        let server = build(Server::new(router as fn() -> Router).disable_signals());
        let handle = server.handle();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", port)).workers(1).run();
            let _ = tx.send(());
        });
        (handle, rx)
    }

    /// Waits for `run` to return, and returns how long that took.
    fn stopped(rx: &mpsc::Receiver<()>, within: Duration) -> Duration {
        let start = Instant::now();
        rx.recv_timeout(within).expect("`run` didn't return");
        start.elapsed()
    }

    fn send(stream: &mut TcpStream, path: &str) {
        let request = format!("GET {path} HTTP/1.1\r\nHost: t\r\n\r\n");
        stream.write_all(request.as_bytes()).unwrap();
    }

    fn get_and_close_path(port: u16, path: &str) -> String {
        let mut stream = connect(port);
        let request = format!("GET {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        let response = read_all(&mut stream);
        response.split("\r\n\r\n").nth(1).unwrap().to_owned()
    }

    /// Reads until the server closes the connection.
    fn read_all(stream: &mut TcpStream) -> String {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn stop_ends_run_and_refuses_new_connections() {
        let (handle, rx) = serve(39604, |s| s);
        assert_eq!(get_and_close(connect(39604)), "ok");

        handle.stop();
        stopped(&rx, Duration::from_secs(5));
        assert!(TcpStream::connect(("127.0.0.1", 39604)).is_err());
    }

    #[test]
    fn a_request_in_flight_finishes_with_connection_close() {
        let (handle, rx) = serve(39605, |s| s);
        let mut stream = connect(39605);
        send(&mut stream, "/slow");
        thread::sleep(Duration::from_millis(100));

        handle.stop();
        let response = read_all(&mut stream);
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("connection: close"), "{response}");
        assert!(response.ends_with("slow done"), "{response}");
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn an_idle_connection_closes_at_once() {
        let (handle, rx) = serve(39606, |s| s);
        let mut stream = connect(39606);
        send(&mut stream, "/");
        let mut buf = [0; 512];
        assert!(stream.read(&mut buf).unwrap() > 0);

        handle.stop();
        assert_eq!(
            read_all(&mut stream),
            "",
            "the idle connection wasn't closed"
        );
        assert!(stopped(&rx, Duration::from_secs(5)) < Duration::from_secs(2));
    }

    static FOREVER_DROPPED: AtomicBool = AtomicBool::new(false);

    struct SetOnDrop(&'static AtomicBool);

    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_timeout_drops_a_request_that_never_ends() {
        fn forever_router() -> Router {
            async fn forever(_req: Request) -> &'static str {
                let _guard = SetOnDrop(&FOREVER_DROPPED);
                pending::<()>().await;
                ""
            }
            Router::new().at("/", get(forever))
        }
        let server = Server::new(forever_router as fn() -> Router)
            .disable_signals()
            .shutdown_timeout(Duration::from_millis(300));
        let handle = server.handle();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", 39607)).workers(1).run();
            let _ = tx.send(());
        });
        let mut stream = connect(39607);
        send(&mut stream, "/");
        thread::sleep(Duration::from_millis(100));

        handle.stop();
        let took = stopped(&rx, Duration::from_secs(5));
        assert!(took >= Duration::from_millis(250), "stopped after {took:?}");
        assert!(FOREVER_DROPPED.load(Ordering::SeqCst));
    }

    #[test]
    fn stop_now_drops_everything_at_once() {
        static DROPPED: AtomicBool = AtomicBool::new(false);
        fn forever_router() -> Router {
            async fn forever(_req: Request) -> &'static str {
                let _guard = SetOnDrop(&DROPPED);
                pending::<()>().await;
                ""
            }
            Router::new().at("/", get(forever))
        }
        let server = Server::new(forever_router as fn() -> Router).disable_signals();
        let handle = server.handle();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", 39608)).workers(1).run();
            let _ = tx.send(());
        });
        let mut stream = connect(39608);
        send(&mut stream, "/");
        thread::sleep(Duration::from_millis(100));

        handle.stop_now();
        assert!(stopped(&rx, Duration::from_secs(5)) < Duration::from_secs(2));
        assert!(DROPPED.load(Ordering::SeqCst));
    }

    #[test]
    fn a_job_finishes_early_when_the_server_drains() {
        let (handle, rx) = serve(39609, |s| s);
        let mut stream = connect(39609);
        send(&mut stream, "/watch");
        let mut buf = [0; 512];
        assert!(stream.read(&mut buf).unwrap() > 0);

        // Without the job finishing, the drain would wait for the 30s timeout.
        handle.stop();
        assert!(stopped(&rx, Duration::from_secs(5)) < Duration::from_secs(2));
        assert!(WATCH_DONE.load(Ordering::SeqCst));
    }

    #[test]
    fn a_job_can_stop_the_server() {
        let (_handle, rx) = serve(39614, |s| s);
        assert_eq!(get_and_close_path(39614, "/stop-later"), "stopping soon");
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_handler_can_stop_the_server() {
        let (_handle, rx) = serve(39610, |s| s);
        let mut stream = connect(39610);
        send(&mut stream, "/quit");

        let response = read_all(&mut stream);
        assert!(response.ends_with("bye"), "{response}");
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_shutdown_signal_stops_the_server() {
        let (tx, rx_signal) = futures::channel::oneshot::channel::<()>();
        let (_handle, rx) = serve(39612, |s| {
            s.shutdown_signal(async move {
                let _ = rx_signal.await;
            })
        });
        assert_eq!(get_and_close(connect(39612)), "ok");

        tx.send(()).unwrap();
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn the_shutdown_signal_ends_when_the_server_stops_otherwise() {
        static DROPPED: AtomicBool = AtomicBool::new(false);
        let (handle, rx) = serve(39613, |s| {
            s.shutdown_signal(async {
                let _guard = SetOnDrop(&DROPPED);
                pending::<()>().await;
            })
        });
        assert_eq!(get_and_close(connect(39613)), "ok");

        handle.stop();
        stopped(&rx, Duration::from_secs(5));
        let start = Instant::now();
        while !DROPPED.load(Ordering::SeqCst) {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "the signal's thread is still waiting"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_stop_during_startup_takes_effect_once_started() {
        let server = Server::new(async || {
            sleep(Duration::from_millis(300)).await;
            router()
        })
        .disable_signals();
        let handle = server.handle();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", 39611)).workers(1).run();
            let _ = tx.send(());
        });

        handle.stop();
        stopped(&rx, Duration::from_secs(5));
    }
}
