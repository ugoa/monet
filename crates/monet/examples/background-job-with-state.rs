//! Background jobs that use the worker's states.
//!
//! `monet::spawn` runs a job on the current worker. A job is written like a handler: an async
//! closure that borrows the states that it needs, up to 16, in any order, each as `&T`. The job below takes
//! two states, `JobStats` and `JobConfig`, and does not touch any other state.
//!
//! The job runs later on this same worker, so plain `Cell`/`RefCell` fields are all you need. The
//! job can also capture its own values with `async move`, and it can call `spawn` again.
//!
//! Try (a job takes 2 seconds):
//!   curl 0.0.0.0:9527/enqueue
//!   curl 0.0.0.0:9527/status    # "1 queued, 0 done"
//!   sleep 2; curl 0.0.0.0:9527/status    # "1 queued, 1 done"

use std::{cell::Cell, time::Duration};

use compio::runtime::time::sleep;
use monet::{Request, Router, StateSet, get};

#[derive(Default)]
struct JobStats {
    queued: Cell<u64>,
    done: Cell<u64>,
}

struct JobConfig {
    delay: Duration,
}

// A state that no job needs. Jobs ignore it.
struct Greeting(&'static str);

async fn enqueue(_req: Request, stats: &JobStats) -> &'static str {
    stats.queued.set(stats.queued.get() + 1);

    // The job borrows two states, like a handler would. It runs after this handler has returned.
    monet::spawn(async |stats: &JobStats, config: &JobConfig| {
        sleep(config.delay).await;
        stats.done.set(stats.done.get() + 1);
    });

    "Job queued, response returned immediately"
}

async fn status(_req: Request, stats: &JobStats, greeting: &Greeting) -> String {
    format!(
        "{} queued, {} done ({})",
        stats.queued.get(),
        stats.done.get(),
        greeting.0
    )
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/enqueue", get(enqueue))
            .at("/status", get(status));

        let states = StateSet::new()
            .with(JobStats::default())
            .with(JobConfig {
                delay: Duration::from_secs(2),
            })
            .with(Greeting("hello"));
        (router, states)
    })
    .bind(addr)
    // One worker, so that all requests below hit the same worker's states.
    .workers(1)
    .run()
}
