//! Background jobs that use the worker's state.
//!
//! A job is written like a handler: `monet::spawn_with` runs an async closure that borrows the
//! worker's state as `&AppState`. The job runs later on this same worker, so plain
//! `Cell`/`RefCell` fields are all you need. The job can also capture its own values with
//! `async move`, and it can call `spawn_with` again.
//!
//! Try (a job takes 2 seconds):
//!   curl 0.0.0.0:9527/enqueue
//!   curl 0.0.0.0:9527/status    # "1 queued, 0 done"
//!   sleep 2; curl 0.0.0.0:9527/status    # "1 queued, 1 done"

use std::{cell::Cell, time::Duration};

use compio::runtime::time::sleep;
use monet::{Router, get};

#[derive(Default)]
struct AppState {
    queued: Cell<u64>,
    done: Cell<u64>,
}

async fn enqueue(app: &AppState) -> &'static str {
    app.queued.set(app.queued.get() + 1);

    // The job borrows the state, like a handler does. It runs after this handler has returned.
    monet::spawn_with(async |state: &AppState| {
        sleep(Duration::from_secs(2)).await;
        state.done.set(state.done.get() + 1);
        println!("state updated");
    });

    "Job queued, response returned immediately"
}

async fn status(app: &AppState) -> String {
    format!("{} queued, {} done", app.queued.get(), app.done.get())
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/enqueue", get(enqueue))
            .at("/status", get(status));
        (router, AppState::default())
    })
    .bind(addr)
    // One worker, so that all requests below hit the same worker's state.
    .workers(1)
    .run()
}
