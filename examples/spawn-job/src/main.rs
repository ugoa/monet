//! `monet::block_on` migrates the db before the server starts. Startup jobs run once, on one of the
//! 3 workers. See stdout.
//!
//! Each curl opens a connection, and connections go to the workers in turn. A job spawned by a
//! handler runs on that worker, so check it over the same connection:
//!
//! curl 0.0.0.0:9527/status
//! curl 0.0.0.0:9527/fire                                    # stdout after 1s: plain job done
//! curl 0.0.0.0:9527/refresh 0.0.0.0:9527/status             # cache warmed: false, 1 queued, 0 done
//! curl --rate 1/s 0.0.0.0:9527/refresh 0.0.0.0:9527/status  # cache warmed: true, 1 queued, 1 done

use std::{cell::Cell, thread, time::Duration};

use monet::{Request, Router, ServerHandle, States, fc::prelude::*, get, rt::time::sleep};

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

async fn fire(_req: Request) -> &'static str {
    monet::spawn(async {
        sleep(Duration::from_secs(1)).await;
        println!("plain job done");
    });
    "fired\n"
}

async fn refresh(_req: Request, cache: &Cache, jobs: &Jobs) -> &'static str {
    cache.warmed.set(false);
    jobs.queued.set(jobs.queued.get() + 1);

    monet::spawn(async |cache: &Cache, jobs: &Jobs| {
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

fn main() {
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
    .spawn(async |cache: &Cache| {
        sleep(Duration::from_millis(200)).await;
        cache.warmed.set(true);
        println!("[{:?}] warmed the cache", thread::current().id());
    })
    // Ends when the server stops, so that it doesn't hold up a graceful stop.
    .spawn(async |jobs: &Jobs, server: &ServerHandle| {
        let tick = async || {
            sleep(Duration::from_secs(5)).await;
            true
        };
        let stop = async || {
            server.draining().await;
            false
        };
        while (tick(), stop()).race().await {
            println!(
                "[{:?}] {} job(s) done on this worker",
                thread::current().id(),
                jobs.done.get()
            );
        }
    })
    .spawn(async move {
        println!("[{:?}] started {version}", thread::current().id());
    })
    .run();
}
