use monet::{
    Router, State,
    test_util::{AppFactory, IntoApp},
};

struct Config(&'static str);

fn state() -> State {
    State::new().add(Config("monet"))
}

#[test]
fn a_router_alone_is_an_app_without_state() {
    let (_, state) = Router::new().into_app();
    assert!(state.is_empty());
}

#[test]
fn router_and_state_are_an_app_in_either_order() {
    let (_, router_first) = (Router::new(), state()).into_app();
    let (_, state_first) = (state(), Router::new()).into_app();

    assert_eq!(router_first.expect::<Config>().0, "monet");
    assert_eq!(state_first.expect::<Config>().0, "monet");
}

#[test]
#[should_panic(expected = "cannot resolve the address passed to `bind`")]
fn bind_panics_for_an_address_that_does_not_resolve() {
    let _ = monet::Server::new(Router::new).bind("127.0.0.1:no-port");
}

#[test]
fn a_factory_may_return_either_order() {
    fn build<M>(factory: impl AppFactory<M>) -> State {
        let app = monet::block_on(factory.build());
        app.into_app().1
    }

    assert_eq!(build(|| (Router::new(), state())).len(), 1);
    assert_eq!(build(|| (state(), Router::new())).len(), 1);
    assert_eq!(build(async || (state(), Router::new())).len(), 1);
}

mod accepting {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use monet::{Request, Router, Server, State, router::get};

    async fn who(_req: Request) -> String {
        format!("{:?}", thread::current().id())
    }

    fn serve(port: u16, workers: usize) {
        thread::spawn(move || {
            Server::new(|| Router::new().at("/", get(who)))
                .bind(("127.0.0.1", port))
                .workers(workers)
                .disable_signal()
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

    pub(super) fn get_and_close(mut stream: TcpStream) -> String {
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response.split("\r\n\r\n").nth(1).unwrap().to_owned()
    }

    #[test]
    fn a_server_serves_every_address_that_it_binds() {
        thread::spawn(|| {
            Server::new(|| Router::new().at("/", get(who)))
                .bind(("127.0.0.1", 39640))
                .bind(("127.0.0.1", 39641))
                .workers(1)
                .disable_signal()
                .run()
        });
        for port in [39640, 39641, 39640] {
            assert!(get_and_close(connect(port)).starts_with("ThreadId"));
        }
    }

    #[test]
    fn connections_go_to_the_workers_in_turn() {
        serve(39601, 2);
        let ids: Vec<String> = (0..4).map(|_| get_and_close(connect(39601))).collect();

        assert_ne!(ids[0], ids[1]);
        assert_eq!(ids[0], ids[2]);
        assert_eq!(ids[1], ids[3]);
    }

    fn serve_with_header_timeout(port: u16, timeout: Option<Duration>) {
        thread::spawn(move || {
            Server::new(|| Router::new().at("/", get(who)))
                .bind(("127.0.0.1", port))
                .workers(1)
                .header_read_timeout(timeout)
                .disable_signal()
                .run()
        });
    }

    /// Reads until the server closes the connection, and returns how long that took.
    fn time_to_close(stream: &mut TcpStream) -> Duration {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let start = Instant::now();
        let mut buf = [0; 1024];
        while stream
            .read(&mut buf)
            .expect("the server should close the connection")
            > 0
        {}
        start.elapsed()
    }

    #[test]
    fn a_client_too_slow_to_send_its_headers_is_disconnected() {
        serve_with_header_timeout(39616, Some(Duration::from_millis(200)));

        let mut stream = connect(39616);
        stream.write_all(b"GET / HTTP/1.1\r\nHost:").unwrap();
        let waited = time_to_close(&mut stream);
        assert!(waited < Duration::from_secs(2), "waited {waited:?}");

        // A kept-alive connection that sends nothing more is closed too.
        let mut stream = connect(39616);
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: t\r\n\r\n")
            .unwrap();
        let waited = time_to_close(&mut stream);
        assert!(waited < Duration::from_secs(2), "waited {waited:?}");
    }

    #[test]
    fn a_request_with_headers_over_the_limit_gets_a_431() {
        thread::spawn(|| {
            Server::new(|| Router::new().at("/", get(who)))
                .bind(("127.0.0.1", 39707))
                .workers(1)
                .max_header_size(1024)
                .disable_signal()
                .run()
        });
        for (size, status) in [(500, "200"), (1500, "431")] {
            let mut stream = connect(39707);
            let token = "x".repeat(size);
            let request =
                format!("GET / HTTP/1.1\r\nHost: t\r\nToken: {token}\r\nConnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status}")),
                "{response}"
            );
        }
    }

    #[test]
    fn without_a_header_timeout_a_slow_client_keeps_its_connection() {
        serve_with_header_timeout(39617, None);

        let mut stream = connect(39617);
        stream.write_all(b"GET / HTTP/1.1\r\nHost:").unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let err = stream.read(&mut [0; 16]).unwrap_err();
        assert!(
            matches!(
                err.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
            "{err}"
        );
        stream
            .write_all(b" t\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }

    #[test]
    fn a_request_knows_the_address_of_its_client() {
        async fn peer(req: Request) -> String {
            format!("{:?}", req.peer_addr())
        }
        thread::spawn(|| {
            Server::new(|| Router::new().at("/", get(peer)))
                .bind(("127.0.0.1", 39620))
                .workers(1)
                .disable_signal()
                .run()
        });

        let stream = connect(39620);
        let local = stream.local_addr().unwrap();
        assert_eq!(get_and_close(stream), format!("{:?}", Some(local)));
    }

    #[test]
    fn a_panicking_handler_gets_a_500_and_the_connection_keeps_serving() {
        async fn panics(_req: Request) -> &'static str {
            panic!("a bug in the handler")
        }
        thread::spawn(|| {
            Server::new(|| Router::new().at("/", get(who)).at("/panic", get(panics)))
                .bind(("127.0.0.1", 39602))
                .workers(1)
                .disable_signal()
                .run()
        });

        let mut stream = connect(39602);
        stream
            .write_all(b"GET /panic HTTP/1.1\r\nHost: t\r\n\r\n")
            .unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();

        let statuses: Vec<&str> = response
            .lines()
            .filter(|l| l.starts_with("HTTP/1.1"))
            .collect();
        assert_eq!(
            statuses,
            ["HTTP/1.1 500 Internal Server Error", "HTTP/1.1 200 OK"]
        );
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
                Server::new(|| (Router::new().at("/", get(needs)), State::new()))
                    .bind(("127.0.0.1", 39603))
                    .workers(2)
                    .disable_signal()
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

    use monet::{
        Control, Request, Router, Server, Sse, Worker,
        router::get,
        rt::time::sleep,
        sse::Event,
        stream::{self, StreamExt},
    };

    use super::accepting::{connect, get_and_close};

    async fn ok(_req: Request) -> &'static str {
        "ok"
    }

    async fn slow(_req: Request) -> &'static str {
        sleep(Duration::from_millis(300)).await;
        "slow done"
    }

    async fn quit(_req: Request, control: &Control) -> &'static str {
        control.trigger_shutdown();
        "bye"
    }

    static WATCH_DONE: AtomicBool = AtomicBool::new(false);

    async fn watch(_req: Request, worker: &Worker) -> &'static str {
        worker.spawn(async |control: &Control| {
            control.shutdown_triggered().await;
            WATCH_DONE.store(true, Ordering::SeqCst);
        });
        "watching"
    }

    async fn stop_later(_req: Request, worker: &Worker) -> &'static str {
        worker.spawn(async |control: &Control| {
            sleep(Duration::from_millis(100)).await;
            control.trigger_shutdown();
        });
        "stopping soon"
    }

    async fn events(_req: Request, control: &Control) -> Sse {
        let hello = stream::iter([Event::new().data("hello")]);
        Sse::new(hello.chain(stream::pending()), control.shutdown_triggered())
    }

    fn router() -> Router {
        Router::new()
            .at("/", get(ok))
            .at("/events", get(events))
            .at("/slow", get(slow))
            .at("/quit", get(quit))
            .at("/watch", get(watch))
            .at("/stop-later", get(stop_later))
    }

    fn serve(
        port: u16,
        build: impl FnOnce(Server<fn() -> Router>) -> Server<fn() -> Router>,
    ) -> (Control, mpsc::Receiver<()>) {
        let server = build(Server::new(router as fn() -> Router).disable_signal());
        let control = server.control();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", port)).workers(1).run();
            let _ = tx.send(());
        });
        (control, rx)
    }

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

    fn read_all(stream: &mut TcpStream) -> String {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn an_event_stream_ends_when_the_server_starts_to_stop() {
        let (control, rx) = serve(39618, |s| s);
        let mut stream = connect(39618);
        send(&mut stream, "/events");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut seen = String::new();
        let mut buf = [0; 1024];
        while !seen.contains("data: hello") {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0, "the stream closed early: {seen}");
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }

        control.trigger_shutdown();
        let rest = read_all(&mut stream);
        assert!(rest.ends_with("0\r\n\r\n"), "the body didn't end: {rest:?}");
        assert!(stopped(&rx, Duration::from_secs(5)) < Duration::from_secs(2));
    }

    #[test]
    fn stop_ends_run_and_refuses_new_connections() {
        let (control, rx) = serve(39604, |s| s);
        assert_eq!(get_and_close(connect(39604)), "ok");

        control.trigger_shutdown();
        stopped(&rx, Duration::from_secs(5));
        assert!(TcpStream::connect(("127.0.0.1", 39604)).is_err());
    }

    #[test]
    fn a_request_in_flight_finishes_with_connection_close() {
        let (control, rx) = serve(39605, |s| s);
        let mut stream = connect(39605);
        send(&mut stream, "/slow");
        thread::sleep(Duration::from_millis(100));

        control.trigger_shutdown();
        let response = read_all(&mut stream);
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("connection: close"), "{response}");
        assert!(response.ends_with("slow done"), "{response}");
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn an_idle_connection_closes_at_once() {
        let (control, rx) = serve(39606, |s| s);
        let mut stream = connect(39606);
        send(&mut stream, "/");
        let mut buf = [0; 512];
        assert!(stream.read(&mut buf).unwrap() > 0);

        control.trigger_shutdown();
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
            .disable_signal()
            .shutdown_timeout(Duration::from_millis(300));
        let control = server.control();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", 39607)).workers(1).run();
            let _ = tx.send(());
        });
        let mut stream = connect(39607);
        send(&mut stream, "/");
        thread::sleep(Duration::from_millis(100));

        control.trigger_shutdown();
        let took = stopped(&rx, Duration::from_secs(5));
        assert!(took >= Duration::from_millis(250), "stopped after {took:?}");
        assert!(FOREVER_DROPPED.load(Ordering::SeqCst));
    }

    #[test]
    fn forcing_drops_everything_at_once() {
        static DROPPED: AtomicBool = AtomicBool::new(false);
        fn forever_router() -> Router {
            async fn forever(_req: Request) -> &'static str {
                let _guard = SetOnDrop(&DROPPED);
                pending::<()>().await;
                ""
            }
            Router::new().at("/", get(forever))
        }
        let server = Server::new(forever_router as fn() -> Router).disable_signal();
        let control = server.control();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", 39608)).workers(1).run();
            let _ = tx.send(());
        });
        let mut stream = connect(39608);
        send(&mut stream, "/");
        thread::sleep(Duration::from_millis(100));

        control.force_shutdown();
        assert!(stopped(&rx, Duration::from_secs(5)) < Duration::from_secs(2));
        assert!(DROPPED.load(Ordering::SeqCst));
    }

    #[test]
    fn a_task_finishes_early_when_the_server_drains() {
        let (control, rx) = serve(39609, |s| s);
        let mut stream = connect(39609);
        send(&mut stream, "/watch");
        let mut buf = [0; 512];
        assert!(stream.read(&mut buf).unwrap() > 0);

        control.trigger_shutdown();
        assert!(stopped(&rx, Duration::from_secs(5)) < Duration::from_secs(2));
        assert!(WATCH_DONE.load(Ordering::SeqCst));
    }

    #[test]
    fn a_task_can_stop_the_server() {
        let (_control, rx) = serve(39614, |s| s);
        assert_eq!(get_and_close_path(39614, "/stop-later"), "stopping soon");
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_handler_can_stop_the_server() {
        let (_control, rx) = serve(39610, |s| s);
        let mut stream = connect(39610);
        send(&mut stream, "/quit");

        let response = read_all(&mut stream);
        assert!(response.ends_with("bye"), "{response}");
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_shutdown_signal_stops_the_server() {
        let (tx, rx_signal) = futures::channel::oneshot::channel::<()>();
        let (_control, rx) = serve(39612, |s| {
            s.shutdown_signal(async move || {
                let _ = rx_signal.await;
            })
        });
        assert_eq!(get_and_close(connect(39612)), "ok");

        tx.send(()).unwrap();
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn disable_signal_keeps_a_shutdown_signal_set_before_it() {
        let (tx, rx_signal) = futures::channel::oneshot::channel::<()>();
        let (_control, rx) = serve(39619, |s| {
            s.shutdown_signal(async move || {
                let _ = rx_signal.await;
            })
            .disable_signal()
        });
        assert_eq!(get_and_close(connect(39619)), "ok");

        tx.send(()).unwrap();
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_shutdown_signal_needn_t_be_send() {
        let (tx, rx_signal) = futures::channel::oneshot::channel::<()>();
        let (_control, rx) = serve(39615, |s| {
            s.shutdown_signal(async move || {
                let not_send = std::rc::Rc::new(());
                monet::rt::time::sleep(Duration::from_millis(1)).await;
                let _ = rx_signal.await;
                drop(not_send);
            })
        });
        assert_eq!(get_and_close(connect(39615)), "ok");

        tx.send(()).unwrap();
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn the_shutdown_signal_ends_when_the_server_stops_otherwise() {
        static DROPPED: AtomicBool = AtomicBool::new(false);
        let (control, rx) = serve(39613, |s| {
            s.shutdown_signal(async || {
                let _guard = SetOnDrop(&DROPPED);
                pending::<()>().await;
            })
        });
        assert_eq!(get_and_close(connect(39613)), "ok");

        control.trigger_shutdown();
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
        .disable_signal();
        let control = server.control();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", 39611)).workers(1).run();
            let _ = tx.send(());
        });

        control.trigger_shutdown();
        stopped(&rx, Duration::from_secs(5));
    }
}

mod server_task {
    use std::{
        cell::Cell,
        future::pending,
        rc::Rc,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant},
    };

    use monet::{Control, Request, Router, Server, router::get, rt::time::sleep};

    use super::accepting::{connect, get_and_close};

    async fn ok(_req: Request) -> &'static str {
        "ok"
    }

    fn router() -> Router {
        Router::new().at("/", get(ok))
    }

    fn serve<J>(
        port: u16,
        timeout: Duration,
        make_task: impl FnOnce() -> J + Send + 'static,
    ) -> (Control, mpsc::Receiver<()>)
    where
        J: AsyncFnOnce(&Control) + 'static,
    {
        let (handle_tx, handle_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let server = Server::new(router as fn() -> Router)
                .disable_signal()
                .shutdown_timeout(timeout)
                .spawn(make_task());
            handle_tx.send(server.control()).unwrap();
            server.bind(("127.0.0.1", port)).workers(1).run();
            let _ = tx.send(());
        });
        (handle_rx.recv().unwrap(), rx)
    }

    fn stopped(rx: &mpsc::Receiver<()>, within: Duration) -> Duration {
        let start = Instant::now();
        rx.recv_timeout(within).expect("`run` didn't return");
        start.elapsed()
    }

    #[test]
    fn a_task_runs_on_the_thread_that_calls_run_and_can_stop_the_server() {
        let (seen_tx, seen_rx) = mpsc::channel();
        let (_control, rx) = serve(39621, Duration::from_secs(30), move || {
            let caller = thread::current().id();
            let runs = Rc::new(Cell::new(0));
            async move |control: &Control| {
                runs.set(runs.get() + 1);
                seen_tx.send(thread::current().id() == caller).unwrap();
                control.trigger_shutdown();
            }
        });
        assert!(seen_rx.recv_timeout(Duration::from_secs(5)).unwrap());
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_task_starts_once_every_worker_has_started() {
        let (body_tx, body_rx) = mpsc::channel();
        let (_control, rx) = serve(39622, Duration::from_secs(30), move || {
            async move |control: &Control| {
                body_tx.send(get_and_close(connect(39622))).unwrap();
                control.trigger_shutdown();
            }
        });
        assert_eq!(body_rx.recv_timeout(Duration::from_secs(5)).unwrap(), "ok");
        stopped(&rx, Duration::from_secs(5));
    }

    static FINISHED: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_graceful_shutdown_waits_for_a_task() {
        let (control, rx) = serve(39623, Duration::from_secs(30), || {
            async |control: &Control| {
                control.shutdown_triggered().await;
                sleep(Duration::from_millis(200)).await;
                FINISHED.store(true, Ordering::SeqCst);
            }
        });
        get_and_close(connect(39623));
        control.trigger_shutdown();
        stopped(&rx, Duration::from_secs(5));
        assert!(FINISHED.load(Ordering::SeqCst));
    }

    #[test]
    fn the_timeout_drops_a_task_that_never_ends() {
        let (control, rx) = serve(39624, Duration::from_millis(200), || {
            async |_: &Control| pending::<()>().await
        });
        get_and_close(connect(39624));
        control.trigger_shutdown();
        assert!(stopped(&rx, Duration::from_secs(5)) < Duration::from_secs(2));
    }

    #[test]
    fn forcing_drops_a_task_at_once() {
        let (control, rx) = serve(39625, Duration::from_secs(30), || {
            async |_: &Control| pending::<()>().await
        });
        get_and_close(connect(39625));
        control.force_shutdown();
        assert!(stopped(&rx, Duration::from_secs(5)) < Duration::from_secs(2));
    }

    #[test]
    fn a_panicking_task_does_not_stop_the_server() {
        let (control, rx) = serve(39626, Duration::from_secs(30), || {
            async |_: &Control| panic!("a server task fails, on purpose")
        });
        thread::sleep(Duration::from_millis(100));
        assert_eq!(get_and_close(connect(39626)), "ok");
        control.trigger_shutdown();
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_task_may_be_a_future_or_take_no_arguments() {
        let (future_tx, future_rx) = mpsc::channel();
        let (closure_tx, closure_rx) = mpsc::channel();
        let server = Server::new(router as fn() -> Router)
            .disable_signal()
            .spawn(async move { future_tx.send(()).unwrap() })
            .spawn(async move || closure_tx.send(()).unwrap());
        let control = server.control();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.bind(("127.0.0.1", 39628)).workers(1).run();
            let _ = tx.send(());
        });

        future_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        closure_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        control.trigger_shutdown();
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_task_can_borrow_from_the_caller() {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let greeting = String::from("hello");
            let runs = Cell::new(0);
            Server::new(router as fn() -> Router)
                .disable_signal()
                .bind(("127.0.0.1", 39629))
                .workers(1)
                .spawn(async |control: &Control| {
                    assert_eq!(greeting, "hello");
                    runs.set(runs.get() + 1);
                    control.trigger_shutdown();
                })
                .run();
            if runs.get() == 1 {
                tx.send(()).unwrap();
            }
        });
        stopped(&rx, Duration::from_secs(5));
    }

    #[test]
    fn a_server_is_send_when_its_tasks_are() {
        fn assert_send<T: Send>(_: &T) {}
        let shared = std::sync::Arc::new(0);
        let server =
            Server::new(router as fn() -> Router).spawn(async move |_: &Control| drop(shared));
        assert_send(&server);
    }

    static STARTED: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_task_does_not_start_when_the_server_stops_during_startup() {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let server = Server::new(router as fn() -> Router)
                .disable_signal()
                .spawn(async |_: &Control| STARTED.store(true, Ordering::SeqCst));
            server.control().trigger_shutdown();
            server.bind(("127.0.0.1", 39627)).workers(1).run();
            let _ = tx.send(());
        });
        stopped(&rx, Duration::from_secs(5));
        assert!(!STARTED.load(Ordering::SeqCst));
    }
}

#[cfg(unix)]
mod unix_socket {
    use std::{
        fs,
        io::{Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        panic::{AssertUnwindSafe, catch_unwind},
        path::{Path, PathBuf},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use monet::{Control, Request, Router, Server, router::get};

    async fn peer(req: Request) -> String {
        format!("peer: {:?}", req.peer_addr())
    }

    fn socket_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("monet-test-{}-{name}.sock", std::process::id()))
    }

    /// Runs a server on the socket at `path`, and returns its handle and a channel that receives
    /// once `run` returns.
    fn serve(path: &Path, workers: usize) -> (Control, mpsc::Receiver<()>) {
        let server = Server::new(|| Router::new().at("/", get(peer)))
            .bind_unix(path)
            .workers(workers)
            .disable_signal();
        let control = server.control();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            server.run();
            let _ = tx.send(());
        });
        (control, rx)
    }

    /// Sends `GET /` on a new connection, once the server listens, and returns the response.
    fn get_root(path: &Path) -> String {
        let start = Instant::now();
        let mut stream = loop {
            match UnixStream::connect(path) {
                Ok(stream) => break stream,
                Err(_) if start.elapsed() < Duration::from_secs(5) => {
                    thread::sleep(Duration::from_millis(20))
                }
                Err(e) => panic!("cannot connect: {e}"),
            }
        };
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    fn stop(control: &Control, stopped: &mpsc::Receiver<()>) {
        control.trigger_shutdown();
        stopped
            .recv_timeout(Duration::from_secs(5))
            .expect("`run` didn't return");
    }

    #[test]
    fn a_server_on_a_unix_socket_serves_requests_and_removes_its_file_when_it_stops() {
        let path = socket_path("serves");
        let (control, stopped) = serve(&path, 2);
        for _ in 0..2 {
            let response = get_root(&path);
            assert!(response.starts_with("HTTP/1.1 200"), "{response}");
            assert!(response.ends_with("peer: None"), "{response}");
        }

        stop(&control, &stopped);
        assert!(!path.exists());
    }

    #[test]
    fn a_server_serves_a_unix_socket_and_a_tcp_address_together() {
        let path = socket_path("both");
        let server = Server::new(|| Router::new().at("/", get(peer)))
            .bind(("127.0.0.1", 39642))
            .bind_unix(&path)
            .workers(1)
            .disable_signal();
        let control = server.control();
        let (tx, stopped) = mpsc::channel();
        thread::spawn(move || {
            server.run();
            let _ = tx.send(());
        });

        let response = get_root(&path);
        assert!(response.ends_with("peer: None"), "{response}");
        let mut tcp = super::accepting::connect(39642);
        tcp.write_all(b"GET / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        tcp.read_to_string(&mut response).unwrap();
        assert!(response.contains("peer: Some(127.0.0.1:"), "{response}");

        stop(&control, &stopped);
        assert!(!path.exists());
    }

    #[test]
    fn a_server_replaces_the_socket_file_of_a_stopped_server() {
        let path = socket_path("stale");
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());

        let (control, stopped) = serve(&path, 1);
        let response = get_root(&path);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        stop(&control, &stopped);
    }
    /// The panic of a server that can't listen on `path`. One that can stops at once.
    fn start_error(path: &Path) -> String {
        let server = Server::new(|| Router::new().at("/", get(peer)))
            .bind_unix(path)
            .workers(1)
            .disable_signal();
        server.control().trigger_shutdown();
        let panic = catch_unwind(AssertUnwindSafe(|| server.run())).unwrap_err();
        panic.downcast_ref::<String>().cloned().unwrap_or_default()
    }

    #[test]
    fn the_socket_of_a_running_server_is_kept() {
        let path = socket_path("live");
        let _ = fs::remove_file(&path);
        let _running = UnixListener::bind(&path).unwrap();

        let message = start_error(&path);
        assert!(message.contains("cannot listen on"), "{message}");
        assert!(message.contains("Address already in use"), "{message}");
        assert!(UnixStream::connect(&path).is_ok());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_file_that_is_not_a_socket_is_kept() {
        let path = socket_path("file");
        fs::write(&path, "keep me").unwrap();

        let message = start_error(&path);
        assert!(message.contains("cannot listen on"), "{message}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep me");
        fs::remove_file(path).unwrap();
    }
}

#[cfg(feature = "view")]
mod view {
    use std::{fs, thread};

    use monet::{Page, Request, Router, Server, State, View, context, router::get};

    use super::accepting::{connect, get_and_close};

    async fn hello(_req: Request, view: &View) -> Page {
        let worker = format!("{:?}", thread::current().id());
        view.render("hello.html", context! { worker })
    }

    #[test]
    fn every_worker_renders_with_the_view_in_its_state() {
        let dir = std::env::temp_dir().join(format!("monet-view-server-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("hello.html"), "hello from {{ worker }}").unwrap();
        let view = View::new(&dir);
        fs::remove_dir_all(&dir).unwrap();

        thread::spawn(move || {
            Server::new(move || {
                let router = Router::new().at("/", get(hello));
                (router, State::new().add(view.clone()))
            })
            .bind(("127.0.0.1", 39643))
            .workers(2)
            .disable_signal()
            .run()
        });
        // Connections go to the two workers in turn.
        let first = get_and_close(connect(39643));
        let second = get_and_close(connect(39643));
        assert!(first.starts_with("hello from ThreadId"), "{first}");
        assert!(second.starts_with("hello from ThreadId"), "{second}");
        assert_ne!(first, second, "both requests went to the same worker");
    }
}
