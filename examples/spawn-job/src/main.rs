use std::{
    cell::Cell,
    thread,
    time::{Duration, Instant},
};

use monet::{Request, Router, ShutdownHandle, State, Worker, fc::prelude::*, get, rt::time::sleep};

struct Db {
    schema: u32,
}

#[derive(Default)]
struct Cache {
    warmed: Cell<bool>,
}

#[derive(Default)]
struct Tasks {
    queued: Cell<u64>,
    done: Cell<u64>,
}

async fn status(_req: Request, db: &Db, cache: &Cache, tasks: &Tasks) -> String {
    format!(
        "{:?}: db schema v{}, cache warmed: {}, {} queued, {} done\n",
        thread::current().id(),
        db.schema,
        cache.warmed.get(),
        tasks.queued.get(),
        tasks.done.get(),
    )
}

async fn fire(_req: Request, worker: &Worker) -> &'static str {
    worker.spawn(async {
        sleep(Duration::from_secs(1)).await;
        println!("plain task done");
    });
    "fired\n"
}

async fn refresh(_req: Request, cache: &Cache, tasks: &Tasks, worker: &Worker) -> &'static str {
    cache.warmed.set(false);
    tasks.queued.set(tasks.queued.get() + 1);

    worker.spawn(async |cache: &Cache, tasks: &Tasks| {
        sleep(Duration::from_millis(500)).await;
        cache.warmed.set(true);
        tasks.done.set(tasks.done.get() + 1);
    });
    "refreshing\n"
}

async fn migrate() -> u32 {
    sleep(Duration::from_millis(2000)).await;
    println!("[{:?}] migrated the db", thread::current().id());
    7
}

async fn load_version() -> String {
    sleep(Duration::from_millis(1000)).await;
    String::from("v1.2.3")
}

async fn announce(version: String) {
    println!("[{:?}] serving {version}", thread::current().id());
}

async fn warm_up() {
    sleep(Duration::from_millis(500)).await;
    println!("warmed up");
}

async fn heartbeat(shutdown: &ShutdownHandle) {
    let beats = Cell::new(0);
    let tick = async || {
        sleep(Duration::from_secs(5)).await;
        true
    };
    let stop = async || {
        shutdown.started().await;
        false
    };
    while (tick(), stop()).race().await {
        beats.set(beats.get() + 1);
        println!("heartbeat {}", beats.get());
    }
    println!("stopped after {} heartbeat(s)", beats.get());
}

fn main() {
    tracing_subscriber::fmt().init();

    let started = Instant::now();

    let (schema, version) = monet::block_on((migrate(), load_version()).join());

    monet::Server::new(move || {
        let router = Router::new()
            .at("/status", get(status))
            .at("/fire", get(fire))
            .at("/refresh", get(refresh));

        let state = State::new()
            .add(Db { schema })
            .add(Cache::default())
            .add(Tasks::default());
        (router, state)
    })
    .bind("127.0.0.1:9527")
    .workers(3)
    .job(announce(version))
    .job(warm_up)
    .job(heartbeat)
    .job(async || println!("ready after {:?}", started.elapsed()))
    .run();

    println!("served for {:?}", started.elapsed());
}
