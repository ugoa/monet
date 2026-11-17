//! Background jobs that use the worker's state.
//!
//! A handler only *borrows* the state (`&AppState`) for the duration of the request, but a
//! background job outlives the request, so it needs an owned handle: `monet::spawn_with`
//! gives the job a cloneable `JobState<AppState>` (derefs to `&AppState`). The job runs on the
//! same worker, so plain `Cell`/`RefCell` fields are still all you need.
//!
//! Try (a job takes 2 seconds):
//!   curl 0.0.0.0:9527/enqueue
//!   curl 0.0.0.0:9527/status    # "1 queued, 0 done"
//!   sleep 2; curl 0.0.0.0:9527/status    # "1 queued, 1 done"

use std::{cell::Cell, time::Duration};

use compio::runtime::time::sleep;
use monet::{JobState, Request, Router, get};

#[derive(Default)]
struct AppState {
    queued: Cell<u64>,
    done: Cell<u64>,
}

async fn enqueue(_req: Request, app: &AppState) -> &'static str {
    app.queued.set(app.queued.get() + 1);

    monet::spawn_with(|app: JobState<AppState>| async move {
        sleep(Duration::from_secs(2)).await;
        app.done.set(app.done.get() + 1);
    });

    "Job queued, response returned immediately"
}

async fn status(_req: Request, app: &AppState) -> String {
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
