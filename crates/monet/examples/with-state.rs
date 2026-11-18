//! Per-worker application state, borrowed as `&AppState` by handlers and middlewares.
//!
//! No `Rc`/`Arc`/`Mutex` needed: every worker thread builds its own states, and requests on that
//! thread get a shared reference to the one that they ask for. Mutation goes through
//! `Cell`/`RefCell` fields.
//!
//! Here the whole app state is one struct, added to the worker's `StateSet` with one `.with(..)`.
//! See `multiple-states` for several independent states.
//!
//! Note the state is *per worker* (per core), so the counters below are per core, not
//! global. Share data across cores by putting an `Arc<..>` field in the state.
//!
//! Try: `curl 0.0.0.0:9527/ ; curl 0.0.0.0:9527/` and compare across workers.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    thread,
};

use monet::{Chain, Request, Response, Router, StateSet, get};

struct AppState {
    worker: thread::ThreadId,
    hits: Cell<u64>,
    paths: RefCell<HashMap<String, u64>>,
}

impl AppState {
    // Runs inside the worker's runtime; could `.await` to open a per-core connection here.
    async fn init() -> Self {
        Self {
            worker: thread::current().id(),
            hits: Cell::new(0),
            paths: RefCell::default(),
        }
    }
}

// An endpoint that does not need the state takes just the request.
async fn root(_req: Request) -> String {
    "hello".to_string()
}

// An endpoint that needs only the state can take just `&AppState`.
async fn greeting(_req: Request, state: &AppState) -> String {
    format!(
        "{:?} served {} request(s), paths so far: {:?}",
        state.worker,
        state.hits.get(),
        state.paths.borrow()
    )
}

// Middlewares get the same `&AppState`.
// Keep `RefCell` borrows short: never hold one across an `.await`.
async fn count(req: Request, chain: Chain<'_>, state: &AppState) -> Response {
    state.hits.set(state.hits.get() + 1);
    *state
        .paths
        .borrow_mut()
        .entry(req.uri().path().to_string())
        .or_default() += 1;

    chain.next(req).await
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(async || {
        let router = Router::new()
            .at("/", get(root))
            .at("/hi", get(greeting))
            .at("/other", get(greeting))
            .wrap_by(count);
        (router, StateSet::new().with(AppState::init().await))
    })
    .bind(addr)
    .run()
}
