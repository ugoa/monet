//! A chat room whose guests are served by different workers. Each worker serves its own sockets,
//! so the room itself must be shared: it's a broadcast channel that every socket subscribes to,
//! and every worker holds a clone of. A state that all workers share has to be `Send` and `Sync`;
//! a state that each worker builds for itself, like the worker's name here, needn't be.
//!
//! Run it with `cargo run -p websocket-chat`, or on compio with
//! `cargo run -p websocket-chat --features compio`. It listens on `127.0.0.1:9527`. Open two or
//! more clients, such as `websocat`, in different terminals:
//!
//! ```sh
//! websocat ws://localhost:9527/chat
//! ```
//!
//! Connections go to the two workers in turn, so the first two guests are served by different
//! workers, and each line that they type reaches both. When the server stops, each socket closes
//! itself with code 1001. A browser answers that close at once, but `websocat` answers it only
//! once its input ends, so press Ctrl-D in its terminal; until then the stop waits for it, up to
//! the 5-second shutdown timeout.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use monet::{
    Request, Response, Router, States,
    fc::future::Race,
    get,
    websocket::{CloseCode, CloseFrame, Message, Utf8Bytes, WebSocket},
};
use tokio::sync::broadcast::{self, error::RecvError};
use tracing::info;

/// The room, which every worker shares. Each worker's states hold a clone of it.
#[derive(Clone)]
struct Room {
    /// The lines that the guests see, from every worker.
    lines: broadcast::Sender<Utf8Bytes>,
    /// How many guests have come in, to give each one a name.
    guests: Arc<AtomicU32>,
}

impl Room {
    fn new() -> Self {
        // A guest that falls this many lines behind misses the oldest ones.
        let (lines, _) = broadcast::channel(64);
        Self {
            lines,
            guests: Arc::default(),
        }
    }

    /// Sends a line to every guest. With no guest left, nobody gets it, which is fine.
    fn say(&self, line: String) {
        let _ = self.lines.send(line.into());
    }
}

/// The name of the worker that serves a socket. Each worker builds its own.
struct WorkerName(String);

enum Event {
    FromGuest(Option<Message>),
    FromRoom(Result<Utf8Bytes, RecvError>),
    ServerStopping,
}

async fn chat(req: Request) -> monet::response::Result<Response> {
    let ws = req.into_websocket()?;
    Ok(ws.on_upgrade(
        async |mut socket: WebSocket, room: &Room, worker: &WorkerName| {
            let name = format!("guest-{}", room.guests.fetch_add(1, Ordering::Relaxed) + 1);
            // Subscribing before saying hello lets the guest see its own arrival.
            let mut lines = room.lines.subscribe();
            info!("{name} joined");
            room.say(format!("{name} joined, served by {}", worker.0));
            loop {
                let stopping = socket.server_stopping();
                let event = (
                    async { Event::FromGuest(socket.recv().await.and_then(Result::ok)) },
                    async { Event::FromRoom(lines.recv().await) },
                    async {
                        stopping.await;
                        Event::ServerStopping
                    },
                )
                    .race()
                    .await;
                match event {
                    Event::FromGuest(Some(Message::Text(text))) => {
                        room.say(format!("{name}: {text}"));
                    }
                    // Pings, which are answered already, binary messages, and the guest's
                    // `Close`, after which `recv` returns `None`.
                    Event::FromGuest(Some(_)) => {}
                    Event::FromGuest(None) => break,
                    Event::FromRoom(Ok(line)) => {
                        if socket.send(Message::Text(line)).await.is_err() {
                            break;
                        }
                    }
                    Event::FromRoom(Err(RecvError::Lagged(missed))) => {
                        let notice = format!("(you missed {missed} line(s))");
                        if socket.send(Message::text(notice)).await.is_err() {
                            break;
                        }
                    }
                    // Every worker holds a sender, so the room never closes while sockets run.
                    Event::FromRoom(Err(RecvError::Closed)) => break,
                    Event::ServerStopping => {
                        let frame = CloseFrame {
                            code: CloseCode::Away,
                            reason: "the server is stopping".into(),
                        };
                        let _ = socket.close(Some(frame)).await;
                        break;
                    }
                }
            }
            info!("{name} left");
            room.say(format!("{name} left"));
        },
    ))
}

fn main() {
    tracing_subscriber::fmt().with_thread_ids(true).init();

    let room = Room::new();
    let workers = AtomicU32::new(0);
    monet::Server::new(move || {
        let worker = WorkerName(format!(
            "worker {}",
            workers.fetch_add(1, Ordering::Relaxed) + 1
        ));
        let router = Router::new().at("/chat", get(chat));
        (router, States::new().add(room.clone()).add(worker))
    })
    .bind("127.0.0.1:9527")
    .workers(2)
    .shutdown_timeout(Duration::from_secs(5))
    .run();
}
