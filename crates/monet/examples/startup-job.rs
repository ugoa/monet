//! The whole picture: states, a router, and background jobs.
//!
//! - The **factory** builds the router and the worker's states.
//! - **`Server::spawn`** starts a job on *one* worker only, so it runs once for the process.
//!   Call it as many times as you need: each job runs once.
//! - **`monet::spawn`** starts a job later, for example in a handler.
//!
//! A job is written like a handler: a future, or an async closure that borrows the states it needs.
//! A startup job starts when the worker's factory returns, so the states are there. The server
//! checks that they exist before it serves, and it does not wait for the job to finish.
//!
//! Several startup jobs:
//!
//! - run **concurrently**, not one after the other. Steps that must run in order go in one job
//!   (here: the migrations, then the cache warm-up).
//! - may land on **different workers**: each job goes to the first worker that takes it. The output
//!   prints the thread of each job.
//! - each borrow only the states that they need, and are checked against the states of the worker
//!   that runs them.
//!
//! The job given to `Server::spawn` only has to be `Send`. To use a value that is not `Send`, put it
//! in a state: a state may be `!Send`, and the job borrows it. Do not call `monet::spawn` in the
//! factory: it panics there.
//!
//! Run it and read the output: each startup job runs once, although there are three workers.
//! Then:
//!   curl 0.0.0.0:9527/status
//!   curl 0.0.0.0:9527/refresh     # a job spawned from a handler

use std::{cell::Cell, thread, time::Duration};

use compio::runtime::time::sleep;
use monet::{Request, Router, StateSet, get};

#[derive(Default)]
struct Cache {
    warmed: Cell<bool>,
}

#[derive(Default)]
struct Db {
    migrated: Cell<bool>,
}

#[derive(Default)]
struct Stats {
    requests: Cell<u64>,
}

async fn status(_req: Request, cache: &Cache, db: &Db, stats: &Stats) -> String {
    stats.requests.set(stats.requests.get() + 1);
    format!(
        "worker {:?}: db migrated: {}, cache warmed: {}, requests: {}\n",
        thread::current().id(),
        db.migrated.get(),
        cache.warmed.get(),
        stats.requests.get(),
    )
}

// A job that starts when a request arrives, with `monet::spawn`.
async fn refresh(_req: Request, cache: &Cache) -> &'static str {
    cache.warmed.set(false);
    monet::spawn(async |cache: &Cache| {
        sleep(Duration::from_millis(200)).await; // pretend to load some data
        cache.warmed.set(true);
    });
    "refreshing the cache of this worker\n"
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    let version = String::from("v1.2.3"); // `Send`, so a startup job can capture it

    monet::Server::new(|| {
        let router = Router::new()
            .at("/status", get(status))
            .at("/refresh", get(refresh));
        let states = StateSet::new()
            .with(Cache::default())
            .with(Db::default())
            .with(Stats::default());
        (router, states)
    })
    .bind(addr)
    .workers(3)
    // 1. Two steps that must run in order: put them in one job.
    .spawn(async |db: &Db, cache: &Cache| {
        sleep(Duration::from_millis(100)).await; // pretend to run the migrations
        db.migrated.set(true);
        println!("[{:?}] startup job 1: ran the migrations", thread::current().id());

        sleep(Duration::from_millis(200)).await; // pretend to load some data
        cache.warmed.set(true);
        println!("[{:?}] startup job 1: then warmed the cache", thread::current().id());
    })
    // 2. A job that never ends: it reports the stats of its worker, without delaying serving.
    .spawn(async |stats: &Stats| {
        loop {
            sleep(Duration::from_secs(5)).await;
            println!(
                "[{:?}] startup job 2: {} requests on this worker",
                thread::current().id(),
                stats.requests.get()
            );
        }
    })
    // 3. A plain future that needs no state, and owns a value that it captured.
    .spawn(async move {
        println!("[{:?}] startup job 3: started {version}", thread::current().id());
    })
    .run()
}
