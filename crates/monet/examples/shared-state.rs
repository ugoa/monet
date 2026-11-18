//! Global data (shared by all workers) mixed with local data (private to one worker).
//!
//! Each worker has its own `AppState` value, with two kinds of fields:
//!
//! - Global fields are an `Arc`. The factory clones the same `Arc` into every worker, so all the
//!   workers use the same data.
//!   - `store` is an `RwLock`: many requests read it, and few requests write it.
//!   - `requests` is an atomic, for a counter.
//! - A local field is a plain `RefCell`. The factory makes a new one for each worker, so only
//!   that worker uses it. It needs no `Arc` and no lock.
//!   - `recent` is the last keys that were written through this worker.
//!
//! The factory closure must be `Send + Sync`, but `RefCell` is not `Sync`. So the closure
//! captures only the global `Arc`s. It builds the `AppState`, and the local fields, on the
//! worker thread.
//!
//! The locking of the global data is inside the methods of `AppState`. A method locks, copies the
//! result out, and unlocks before it returns. No guard leaves the method, so a handler cannot hold
//! a guard across an `.await`. (A `std::sync` guard held across an `.await` can cause a deadlock,
//! because many requests share one worker thread.) For the local `RefCell`, also keep each
//! borrow short and never hold it across an `.await`.
//!
//! Try:
//!   curl -X PUT -d 'blue' 0.0.0.0:9527/kv/color   # created `color`
//!   curl 0.0.0.0:9527/kv/color                    # blue
//!   curl 0.0.0.0:9527/kv/size                     # no key `size` (404)
//!   curl 0.0.0.0:9527/stats

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

use http::StatusCode;
use monet::{Chain, Path, Request, Response, Router, StateSet, get};
use serde::Deserialize;

struct AppState {
    // Global: the same data in all workers.
    requests: Arc<AtomicU64>,
    store: Arc<RwLock<HashMap<String, String>>>,
    // Local: a separate value in each worker.
    recent: RefCell<Vec<String>>,
}

impl AppState {
    fn get(&self, key: &str) -> Option<String> {
        self.store.read().unwrap().get(key).cloned() // copy out; the guard drops here
    }

    fn set(&self, key: String, value: String) -> Option<String> {
        self.store.write().unwrap().insert(key, value)
    }

    fn len(&self) -> usize {
        self.store.read().unwrap().len()
    }

    fn remember(&self, key: String) {
        let mut recent = self.recent.borrow_mut();
        recent.push(key);
        if recent.len() > 3 {
            recent.remove(0);
        }
    }
}

#[derive(Deserialize)]
struct Key {
    key: String,
}

async fn read_key(req: Request, app: &AppState) -> Result<(StatusCode, String), monet::Error> {
    let Path(Key { key }) = req.path()?;

    Ok(match app.get(&key) {
        Some(value) => (StatusCode::OK, value),
        None => (StatusCode::NOT_FOUND, format!("no key `{key}`")),
    })
}

async fn write_key(req: Request, app: &AppState) -> Result<String, monet::Error> {
    let Path(Key { key }) = req.path()?;

    // Do all `.await` work BEFORE the lock. `AppState::set` locks, writes, and unlocks.
    let body = req.into_bytes().await?;
    let value = String::from_utf8_lossy(&body).into_owned();

    app.remember(key.clone()); // local: no lock
    Ok(match app.set(key.clone(), value) {
        Some(_) => format!("updated `{key}`"),
        None => format!("created `{key}`"),
    })
}

async fn stats(_req: Request, app: &AppState) -> String {
    format!(
        "all workers: {} request(s), {} key(s)\nthis worker: last written keys {:?}",
        app.requests.load(Relaxed),
        app.len(),
        app.recent.borrow(),
    )
}

async fn count(req: Request, chain: Chain<'_>, app: &AppState) -> Response {
    app.requests.fetch_add(1, Relaxed);
    chain.next(req).await
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    // The global data: made one time, before the server starts.
    let requests = Arc::new(AtomicU64::new(0));
    let store = Arc::new(RwLock::new(HashMap::new()));

    monet::Server::new(async move || {
        let router = Router::new()
            .at("/kv/{key}", get(read_key).put(write_key))
            .at("/stats", get(stats))
            .wrap_by(count);

        let state = AppState {
            requests: Arc::clone(&requests), // global: each worker gets a clone of the same Arc
            store: Arc::clone(&store),
            recent: RefCell::default(), // local: each worker makes its own
        };
        (router, StateSet::new().with(state))
    })
    .bind(addr)
    .run()
}
