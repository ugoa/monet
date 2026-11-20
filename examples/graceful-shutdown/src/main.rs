//! Press Ctrl-C once to stop the server gracefully, and a second time to stop it now. The server
//! also stops when a handler asks it to, and by itself after 10 minutes.
//!
//! curl 0.0.0.0:9527/slow         # press Ctrl-C within 5s: the request still gets its answer
//! curl 0.0.0.0:9527/log/hello    # buffered, and written out once the server has stopped
//! curl 0.0.0.0:9527/quit         # a handler stops the server
//!
//! A graceful stop waits up to 10s for requests to finish, then drops what is left.

use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use monet::{Error, Path, Request, Router, ServerHandle, States, get, rt::time::sleep};
use serde::Deserialize;
use tracing_subscriber::filter::LevelFilter;

/// Lines waiting to be written out. Shared by all workers.
#[derive(Clone, Default)]
struct LogStorage(Arc<Mutex<Vec<String>>>);

impl LogStorage {
    fn flush(&self, why: &str) {
        let lines = std::mem::take(&mut *self.0.lock().unwrap());
        println!("{why}: wrote {} line(s) {lines:?}", lines.len());
    }
}

async fn slow(_req: Request) -> &'static str {
    sleep(Duration::from_secs(5)).await;
    "done after 5s\n"
}

#[derive(Deserialize)]
struct Line {
    text: String,
}

async fn log(req: Request, logs: &LogStorage) -> Result<&'static str, Error> {
    let Path(Line { text }) = req.path()?;
    logs.0.lock().unwrap().push(text);
    Ok("buffered\n")
}

// Every worker has the server's handle as a state.
async fn quit(_req: Request, handle: &ServerHandle) -> &'static str {
    handle.stop();
    "stopping\n"
}

fn main() {
    // Shows monet's shutdown messages.
    tracing_subscriber::fmt()
        .with_max_level(LevelFilter::INFO)
        .init();

    let buffer = LogStorage::default();
    let server = monet::Server::new(move || {
        let router = Router::new()
            .at("/slow", get(slow))
            .at("/log/{text}", get(log))
            .at("/quit", get(quit));
        (router, States::new().add(buffer.clone()))
    })
    .bind("0.0.0.0:9527")
    .workers(2)
    .shutdown_timeout(Duration::from_secs(10));

    // A handle stops the server from any thread.
    let handle = server.handle();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(600));
        handle.stop();
    });

    server.run();
    println!("the server has stopped");
}
