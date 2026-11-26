//! WebSockets: a handler checks the handshake with `req.into_websocket()`, and its callback talks to
//! the client once the connection is upgraded. The callback runs on the worker that served the
//! request, so it can hold per-worker state that isn't `Send`.
//!
//! Run it with `cargo run -p websocket`, or on compio with
//! `cargo run -p websocket --features compio`, then open http://localhost:9527 in a browser. It
//! listens on `0.0.0.0:9527`. Any WebSocket client works, too:
//!
//! ```sh
//! websocat ws://localhost:9527/echo    # echoes each message
//! websocat ws://localhost:9527/clock   # the time every second, until the server stops
//! curl -i 0.0.0.0:9527/echo            # 400: not a WebSocket handshake
//! ```
//!
//! An open socket keeps a graceful stop waiting until the shutdown timeout, 5 seconds here. The
//! clock closes itself as soon as the server starts to stop, while the echo socket doesn't, so it
//! is dropped when the timeout passes.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use monet::{
    Request, Response, Router, ShutdownHandle, States,
    fc::future::Race,
    get,
    response::Result,
    rt::time::sleep,
    types::Html,
    websocket::{CloseCode, CloseFrame, Message},
};

/// The sockets open on this worker. Each worker has its own count, so it's an `Rc`.
#[derive(Clone, Default)]
struct Sockets(Rc<Cell<u32>>);

impl Sockets {
    fn open(&self) -> u32 {
        self.0.set(self.0.get() + 1);
        self.0.get()
    }

    fn close(&self) {
        self.0.set(self.0.get() - 1);
    }
}

async fn page(_req: Request) -> Html<&'static str> {
    Html(include_str!("page.html"))
}

async fn echo(req: Request, sockets: &Sockets) -> Result<Response> {
    let sockets = sockets.clone();
    Ok(req.into_websocket()?.on_upgrade(async move |mut socket| {
        let open = sockets.open();
        let hello = format!("connected, {open} socket(s) open on this worker");
        if socket.send(Message::text(hello)).await.is_ok() {
            while let Some(Ok(msg)) = socket.recv().await {
                if let Message::Text(_) | Message::Binary(_) = msg
                    && socket.send(msg).await.is_err()
                {
                    break;
                }
            }
        }
        sockets.close();
    }))
}

enum Event {
    Message(bool),
    Tick,
    Stop,
}

async fn clock(req: Request, shutdown: &ShutdownHandle) -> Result<Response> {
    let shutdown = shutdown.clone();
    Ok(req.into_websocket()?.on_upgrade(async move |mut socket| {
        loop {
            let event = (
                async { Event::Message(socket.recv().await.is_some_and(|msg| msg.is_ok())) },
                async {
                    sleep(Duration::from_secs(1)).await;
                    Event::Tick
                },
                async {
                    shutdown.started().await;
                    Event::Stop
                },
            )
                .race()
                .await;
            match event {
                Event::Message(true) => {}
                Event::Message(false) => break,
                Event::Tick => {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
                    let text = format!("{} seconds since 1970", now.as_secs());
                    if socket.send(Message::text(text)).await.is_err() {
                        break;
                    }
                }
                Event::Stop => {
                    let frame = CloseFrame {
                        code: CloseCode::Away,
                        reason: "the server is stopping".into(),
                    };
                    let _ = socket.close(Some(frame)).await;
                    while socket.recv().await.is_some() {}
                    break;
                }
            }
        }
    }))
}

fn main() {
    tracing_subscriber::fmt::init();

    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(page))
            .at("/echo", get(echo))
            .at("/clock", get(clock));
        (router, States::new().add(Sockets::default()))
    })
    .bind("0.0.0.0:9527")
    .shutdown_timeout(Duration::from_secs(5))
    .run();
}
