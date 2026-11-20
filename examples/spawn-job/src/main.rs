//! `monet::block_on` migrates the db before the server starts. Once every worker has started, four
//! `on_ready` jobs announce the version, warm up, send a heartbeat every 5s until the server stops,
//! and report how long startup took. See stdout.
//!
//! Each curl opens a connection, and connections go to the workers in turn. A job spawned by a
//! handler runs on that worker, so check it over the same connection:
//!
//! curl 0.0.0.0:9527/status
//! curl 0.0.0.0:9527/fire                                    # stdout after 1s: plain job done
//! curl 0.0.0.0:9527/refresh 0.0.0.0:9527/status             # cache warmed: false, 1 queued, 0 done
//! curl --rate 1/s 0.0.0.0:9527/refresh 0.0.0.0:9527/status  # cache warmed: true, 1 queued, 1 done

use std::{
    cell::Cell,
    thread,
    time::{Duration, Instant},
};

use monet::{
    Request, Router, ShutdownHandle, States, Worker, fc::prelude::*, get, rt::time::sleep,
};

struct Db {
    schema: u32,
}

#[derive(Default)]
struct Cache {
    warmed: Cell<bool>,
}

#[derive(Default)]
struct Jobs {
    queued: Cell<u64>,
    done: Cell<u64>,
}

async fn status(_req: Request, db: &Db, cache: &Cache, jobs: &Jobs) -> String {
    format!(
        "{:?}: db schema v{}, cache warmed: {}, {} queued, {} done\n",
        thread::current().id(),
        db.schema,
        cache.warmed.get(),
        jobs.queued.get(),
        jobs.done.get(),
    )
}

async fn fire(_req: Request, worker: &Worker) -> &'static str {
    worker.spawn(async {
        sleep(Duration::from_secs(1)).await;
        println!("plain job done");
    });
    "fired\n"
}

async fn refresh(_req: Request, cache: &Cache, jobs: &Jobs, worker: &Worker) -> &'static str {
    cache.warmed.set(false);
    jobs.queued.set(jobs.queued.get() + 1);

    worker.spawn(async |cache: &Cache, jobs: &Jobs| {
        sleep(Duration::from_millis(500)).await;
        cache.warmed.set(true);
        jobs.done.set(jobs.done.get() + 1);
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

// The three forms of an `on_ready` job. Each one runs on the thread that calls `run`, once every
// worker has started, so it needn't be `Send`.

/// A plain future: pass what calling it returns, `announce(version)`.
async fn announce(version: String) {
    println!("[{:?}] serving {version}", thread::current().id());
}

/// No arguments: pass the function itself.
async fn warm_up() {
    sleep(Duration::from_millis(500)).await;
    println!("warmed up");
}

/// With the server's handle: pass the function itself. A graceful stop waits for it.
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
    let started = Instant::now();

    // Finishes before the server starts. Both tasks run concurrently.
    let (schema, version) = monet::block_on((migrate(), load_version()).join());

    monet::Server::new(move || {
        let router = Router::new()
            .at("/status", get(status))
            .at("/fire", get(fire))
            .at("/refresh", get(refresh));

        let states = States::new()
            .add(Db { schema })
            .add(Cache::default())
            .add(Jobs::default());
        (router, states)
    })
    .bind("0.0.0.0:9527")
    .workers(3)
    .on_ready(announce(version))
    .on_ready(warm_up)
    .on_ready(heartbeat)
    // A closure that borrows `started` from `main`. It needn't be `'static`, because `run` returns
    // only once every job is done.
    .on_ready(async || println!("ready after {:?}", started.elapsed()))
    .run();

    println!("served for {:?}", started.elapsed());
}
