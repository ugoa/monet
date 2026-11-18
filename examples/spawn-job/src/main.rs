//! Startup jobs run once for the whole process, on one of the 3 workers: see stdout.
//!
//! curl 0.0.0.0:9527/status
//! curl 0.0.0.0:9527/fire              # stdout after 1s: plain job done
//! curl 0.0.0.0:9527/refresh
//! curl 0.0.0.0:9527/status            # cache warmed: false, 1 queued, 0 done
//! sleep 1; curl 0.0.0.0:9527/status   # cache warmed: true, 1 queued, 1 done

use std::{cell::Cell, thread, time::Duration};

use compio::runtime::time::sleep;
use monet::{Request, Router, StateSet, get};

#[derive(Default)]
struct Db {
    migrated: Cell<bool>,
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
        "{:?}: db migrated: {}, cache warmed: {}, {} queued, {} done\n",
        thread::current().id(),
        db.migrated.get(),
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

fn main() {
    let version = String::from("v1.2.3");

    monet::Server::new(|| {
        let router = Router::new()
            .at("/status", get(status))
            .at("/fire", get(fire))
            .at("/refresh", get(refresh));

        let states = StateSet::new()
            .add(Db::default())
            .add(Cache::default())
            .add(Jobs::default());
        (router, states)
    })
    .bind("0.0.0.0:9527")
    .workers(3)
    .spawn(async |db: &Db, cache: &Cache| {
        sleep(Duration::from_millis(100)).await;
        db.migrated.set(true);
        println!("[{:?}] migrated the db", thread::current().id());

        sleep(Duration::from_millis(200)).await;
        cache.warmed.set(true);
        println!("[{:?}] then warmed the cache", thread::current().id());
    })
    .spawn(async |jobs: &Jobs| {
        loop {
            sleep(Duration::from_secs(5)).await;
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
