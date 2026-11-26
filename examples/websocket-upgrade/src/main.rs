//! WebSockets: a handler checks the handshake with `req.into_websocket()`, and its callback talks to
//! the client once the connection is upgraded. The callback runs on the worker that served the
//! request, so it can borrow the worker's states, which needn't be `Send`.
//!
//! Run it with `cargo run -p websocket-upgrade`, or on compio with
//! `cargo run -p websocket-upgrade --features compio`, then open http://localhost:9527 in a
//! browser. It listens on `0.0.0.0:9527`. Any WebSocket client works, too:
//!
//! ```sh
//! websocat ws://localhost:9527/echo    # echoes each message
//! websocat ws://localhost:9527/clock   # the time every second, until the server stops
//! curl -i 0.0.0.0:9527/echo            # 400: not a WebSocket handshake
//! ```
//!
//! An open socket keeps a graceful stop waiting until the shutdown timeout, 5 seconds here. The
//! clock closes itself as soon as the server starts to stop, while the echo socket doesn't, so it
//! is dropped when the timeout passes. The echo socket pings the client every 10 seconds, and
//! ends if the client stops answering.
//!
//! The server logs each socket's life at INFO: when it opens, each message, and how it closes. The
//! thread ID in each line shows which worker serves the socket.

use std::{
    cell::Cell,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use monet::{
    Request, Response, Router, States,
    fc::future::Race,
    get,
    response::Result,
    rt::time::sleep,
    types::Html,
    websocket::{CloseCode, CloseFrame, Message, WebSocket},
};
use tracing::{info, warn};

/// The sockets open on this worker. Each worker has its own count, so it needn't be atomic.
#[derive(Default)]
struct Sockets(Cell<u32>);

impl Sockets {
    fn open(&self) -> u32 {
        self.0.set(self.0.get() + 1);
        self.0.get()
    }

    fn close(&self) {
        self.0.set(self.0.get() - 1);
    }
}

async fn echo(req: Request) -> Result<Response> {
    let ws = req.into_websocket()?.keepalive(Duration::from_secs(10));
    Ok(
        ws.on_upgrade(async |mut socket: WebSocket, sockets: &Sockets| {
            let open = sockets.open();
            info!(open, "echo: socket opened");
            let hello = format!("connected, {open} socket(s) open on this worker");
            if socket.send(Message::text(hello)).await.is_ok() {
                while let Some(msg) = socket.recv().await {
                    let msg = match msg {
                        Ok(msg) => msg,
                        Err(e) => {
                            warn!("echo: the socket failed: {e}");
                            break;
                        }
                    };
                    match &msg {
                        Message::Text(text) => info!(text = text.as_str(), "echo: text"),
                        Message::Binary(bytes) => info!(len = bytes.len(), "echo: binary"),
                        Message::Close(frame) => log_close("echo", frame.as_ref()),
                        // Pongs, and pings that are answered automatically.
                        _ => continue,
                    }
                    if let Message::Text(_) | Message::Binary(_) = msg
                        && socket.send(msg).await.is_err()
                    {
                        break;
                    }
                }
            }
            sockets.close();
            info!(open = sockets.0.get(), "echo: socket closed");
        }),
    )
}

/// Logs a `Close` message from the client, with its code and reason if it has them.
fn log_close(route: &str, frame: Option<&CloseFrame>) {
    match frame {
        Some(frame) => info!(
            code = u16::from(frame.code),
            reason = frame.reason.as_str(),
            "{route}: the client closed the socket"
        ),
        None => info!("{route}: the client closed the socket"),
    }
}

enum Event {
    Message(Option<Message>),
    Tick,
    Stop,
}

async fn clock(req: Request) -> Result<Response> {
    Ok(req
        .into_websocket()?
        .on_upgrade(async |mut socket: WebSocket| {
            info!("clock: socket opened");
            loop {
                let stopping = socket.server_stopping();
                let event = (
                    async { Event::Message(socket.recv().await.and_then(|msg| msg.ok())) },
                    async {
                        sleep(Duration::from_secs(1)).await;
                        Event::Tick
                    },
                    async {
                        stopping.await;
                        Event::Stop
                    },
                )
                    .race()
                    .await;
                match event {
                    Event::Message(Some(Message::Close(frame))) => {
                        log_close("clock", frame.as_ref())
                    }
                    Event::Message(Some(_)) => {}
                    Event::Message(None) => break,
                    Event::Tick => {
                        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
                        let text = format!("{} seconds since 1970", now.as_secs());
                        if let Err(e) = socket.send(Message::text(text)).await {
                            warn!("clock: sending a tick failed: {e}");
                            break;
                        }
                    }
                    Event::Stop => {
                        info!("clock: the server is stopping, closing the socket");
                        let frame = CloseFrame {
                            code: CloseCode::Away,
                            reason: "the server is stopping".into(),
                        };
                        let _ = socket.close(Some(frame)).await;
                        break;
                    }
                }
            }
            info!("clock: socket closed");
        }))
}

fn main() {
    tracing_subscriber::fmt().with_thread_ids(true).init();

    monet::Server::new(|| {
        let router = Router::new()
            .at("/echo", get(echo))
            .at("/clock", get(clock));
        (router, States::new().add(Sockets::default()))
    })
    .bind("0.0.0.0:9527")
    .shutdown_timeout(Duration::from_secs(5))
    .run();
}
