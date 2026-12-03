use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use monet::{
    Path, Request, Router, ShutdownHandle, States, get, response::Result, rt::time::sleep,
};
use serde::Deserialize;
use tracing_subscriber::filter::LevelFilter;

#[derive(Clone, Default)]
struct LogStorage(Arc<Mutex<Vec<String>>>);

async fn slow(_req: Request) -> &'static str {
    sleep(Duration::from_secs(5)).await;
    "done after 5s\n"
}

#[derive(Deserialize)]
struct Line {
    text: String,
}

async fn log(req: Request, logs: &LogStorage) -> Result<&'static str> {
    let Path(Line { text }) = req.path()?;
    logs.0.lock().unwrap().push(text);
    Ok("buffered\n")
}

async fn quit(_req: Request, shutdown: &ShutdownHandle) -> &'static str {
    shutdown.start();
    "stopping\n"
}

fn main() {
    tracing_subscriber::fmt()
        .with_max_level(LevelFilter::INFO)
        .init();

    let buffer = LogStorage::default();
    let logs = buffer.clone();
    let server = monet::Server::new(move || {
        let router = Router::new()
            .at("/slow", get(slow))
            .at("/log/{text}", get(log))
            .at("/quit", get(quit));
        (router, States::new().add(buffer.clone()))
    })
    .bind("127.0.0.1:9527")
    .workers(2)
    .shutdown_timeout(Duration::from_secs(10));

    let shutdown = server.shutdown_handle();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(600));
        shutdown.start();
    });

    server.run();
    println!("the server has stopped");
    for line in logs.0.lock().unwrap().iter() {
        println!("log: {line}");
    }
}
