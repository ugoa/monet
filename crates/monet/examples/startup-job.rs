//! The whole picture: states, a router, and background jobs.
//!
//! - The **factory** builds the router and the worker's states.
//! - **`Server::spawn_local`** starts a job on *every* worker when the server starts.
//! - **`Server::spawn`** starts a job on *one* worker only, so it runs once for the process.
//! - **`monet::spawn`** starts a job later, for example in a handler.
//!
//! A job is written like a handler: a future, or an async closure that borrows the states it needs.
//! A startup job starts when the worker's factory returns, so the states are there. The server
//! checks that they exist before it serves, and it does not wait for the job to finish.
//!
//! Each worker has its own states, so the `Server::spawn_local` job warms the cache of every worker. A job
//! given to `Server::spawn_local` must be `Clone + Send + Sync` (the server hands a copy to each worker
//! thread). To use a value that is not `Send` or not `Clone`, put it in a state: a state may be
//! `!Send`, and the job borrows it. Do not call `monet::spawn` in the factory: it panics there.
//!
//! Run it and read the output: the cache is warmed three times, and the one-time job runs once.
//! Then:
//!   curl 0.0.0.0:9527/status
//!   curl 0.0.0.0:9527/refresh     # a job spawned from a handler

use std::{cell::Cell, time::Duration};

use compio::runtime::time::sleep;
use monet::{Request, Router, StateSet, get};

#[derive(Default)]
struct Cache {
    warmed: Cell<bool>,
}

async fn status(_req: Request, cache: &Cache) -> String {
    format!("cache warmed: {}", cache.warmed.get())
}

// A job that starts when a request arrives, with `monet::spawn`.
async fn refresh(_req: Request, cache: &Cache) -> &'static str {
    cache.warmed.set(false);
    monet::spawn(async |cache: &Cache| {
        sleep(Duration::from_millis(200)).await; // pretend to load some data
        cache.warmed.set(true);
    });
    "refreshing the cache of this worker"
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/status", get(status))
            .at("/refresh", get(refresh));
        let states = StateSet::new().with(Cache::default());
        (router, states)
    })
    .bind(addr)
    .workers(3)
    // Runs once on EVERY worker: each worker warms its own cache.
    .spawn_local(async |cache: &Cache| {
        sleep(Duration::from_millis(200)).await; // pretend to load some data
        cache.warmed.set(true);
        println!("startup job: warmed the cache of one worker");
    })
    // Runs once for the whole PROCESS, on the first worker that is ready.
    .spawn(async |cache: &Cache| {
        println!(
            "one-time startup job (for example a migration), cache warmed yet: {}",
            cache.warmed.get()
        );
    })
    .run()
}
