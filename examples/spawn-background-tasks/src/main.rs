use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use monet::{
    Request, Router, ShutdownHandle, State, Worker, fc::prelude::*, router::get, rt::time::sleep,
};

struct Db {
    schema: u32,
}

#[derive(Default)]
struct Cache {
    warmed: Cell<bool>,
}

async fn status(_req: Request, db: &Db, cache: &Cache) -> String {
    format!(
        "db schema v{}, cache warmed: {}\n",
        db.schema,
        cache.warmed.get()
    )
}

async fn fire(_req: Request, worker: &Worker) -> &'static str {
    worker.spawn(sleep(Duration::from_secs(1)));
    "fired\n"
}

async fn refresh(_req: Request, cache: &Cache, worker: &Worker) -> &'static str {
    cache.warmed.set(false);
    worker.spawn(async |cache: &Cache| {
        sleep(Duration::from_millis(500)).await;
        cache.warmed.set(true);
    });
    "refreshing\n"
}

async fn migrate() -> u32 {
    sleep(Duration::from_millis(500)).await;
    7
}

async fn announce(version: &str) {
    println!("serving {version}");
}

async fn warm_up() {
    sleep(Duration::from_millis(500)).await;
}

async fn heartbeat(shutdown: &ShutdownHandle) {
    let tick = async || {
        sleep(Duration::from_secs(5)).await;
        true
    };
    let stop = async || {
        shutdown.triggered().await;
        false
    };
    while (tick(), stop()).race().await {
        println!("heartbeat");
    }
}

fn main() {
    tracing_subscriber::fmt().init();

    let started = Instant::now();
    let schema = monet::block_on(migrate());

    monet::Server::new(move || {
        let router = Router::new()
            .at("/status", get(status))
            .at("/fire", get(fire))
            .at("/refresh", get(refresh));
        (
            router,
            State::new().add(Db { schema }).add(Cache::default()),
        )
    })
    .bind("127.0.0.1:9527")
    .workers(2)
    .spawn(announce("v1.2.3"))
    .spawn(warm_up)
    .spawn(heartbeat)
    .spawn(async || println!("ready after {:?}", started.elapsed()))
    .run();
}
