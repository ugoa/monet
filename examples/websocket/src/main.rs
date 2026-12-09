use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use monet::{
    Request, Response, Router, State,
    fc::future::Race,
    get,
    response::Result,
    websocket::{CloseCode, CloseFrame, Message, Utf8Bytes, WebSocket},
};
use tokio::sync::broadcast::{self, error::RecvError};

async fn echo(req: Request) -> Result<Response> {
    let ws = req.into_websocket()?.keepalive(Duration::from_secs(10));
    Ok(ws.on_upgrade(async |mut socket: WebSocket| {
        while let Some(Ok(msg)) = socket.recv().await {
            if (msg.is_text() || msg.is_binary()) && socket.send(msg).await.is_err() {
                break;
            }
        }
    }))
}

/// Shared by all workers: each worker's state holds a clone.
#[derive(Clone)]
struct Room {
    lines: broadcast::Sender<Utf8Bytes>,
    guests: Arc<AtomicU32>,
}

impl Room {
    fn say(&self, line: String) {
        let _ = self.lines.send(line.into());
    }
}

/// Built by each worker for itself, so it needn't be `Send`.
struct WorkerName(String);

enum Event {
    FromGuest(Option<Message>),
    FromRoom(Result<Utf8Bytes, RecvError>),
    ServerStopping,
}

async fn chat(req: Request) -> Result<Response> {
    let ws = req.into_websocket()?;
    Ok(ws.on_upgrade(
        async |mut socket: WebSocket, room: &Room, worker: &WorkerName| {
            let name = format!("guest-{}", room.guests.fetch_add(1, Ordering::Relaxed) + 1);
            let mut lines = room.lines.subscribe();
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
                        room.say(format!("{name}: {text}"))
                    }
                    Event::FromGuest(Some(_)) | Event::FromRoom(Err(RecvError::Lagged(_))) => {}
                    Event::FromRoom(Ok(line)) => {
                        if socket.send(Message::Text(line)).await.is_err() {
                            break;
                        }
                    }
                    Event::FromGuest(None) | Event::FromRoom(Err(RecvError::Closed)) => break,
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
            room.say(format!("{name} left"));
        },
    ))
}

fn main() {
    tracing_subscriber::fmt().init();

    let room = Room {
        lines: broadcast::channel(64).0,
        guests: Arc::default(),
    };
    let workers = AtomicU32::new(0);
    monet::Server::new(move || {
        let worker = WorkerName(format!(
            "worker {}",
            workers.fetch_add(1, Ordering::Relaxed)
        ));
        let router = Router::new().at("/echo", get(echo)).at("/chat", get(chat));
        (router, State::new().add(room.clone()).add(worker))
    })
    .bind("127.0.0.1:9527")
    .workers(2)
    .shutdown_timeout(Duration::from_secs(5))
    .run();
}
