//! Press Ctrl-C once to stop the server gracefully, and a second time to stop it now. The server
//! also stops when a handler or a background job asks it to, and by itself after 10 minutes.
//!
//! curl 0.0.0.0:9527/slow         # press Ctrl-C within 5s: the request still gets its answer
//! curl 0.0.0.0:9527/log/hello    # buffered: written out every 10s, and once more when stopping
//! curl 0.0.0.0:9527/quit         # a handler stops the server
//! touch STOP                     # a background job stops the server
//!
//! A graceful stop waits up to 10s for requests and jobs to finish, then drops what is left.

use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use monet::{
    Error, Path, Request, Router, ServerHandle, States, fc::prelude::*, get, rt::time::sleep,
};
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

// A job that loops forever would hold up a graceful stop until the timeout. This one watches
// for the stop, writes out what is left, and returns.
async fn forever_loop_bg_job(buffer: &LogStorage, server: &ServerHandle) {
    loop {
        let tick = async {
            sleep(Duration::from_secs(10)).await;
            true
        };
        let stop = async {
            server.draining().await;
            false
        };
        if !(tick, stop).race().await {
            buffer.flush("stopping");
            break;
        }
        buffer.flush("every 10s");
    }
}

// A job can stop the server too. This one is a maintenance switch: it stops the server when a
// file named `STOP` appears in the current directory.
async fn monitor_stop_file_to_terminate(server: &ServerHandle) {
    while !std::fs::exists("STOP").unwrap_or(false) {
        sleep(Duration::from_secs(1)).await;
    }
    let _ = std::fs::remove_file("STOP");
    println!("found the STOP file");
    server.stop();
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
    .shutdown_timeout(Duration::from_secs(10))
    .spawn(forever_loop_bg_job)
    .spawn(monitor_stop_file_to_terminate);

    // A handle stops the server from any thread.
    let handle = server.handle();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(600));
        handle.stop();
    });

    server.run();
    println!("the server has stopped");
}
