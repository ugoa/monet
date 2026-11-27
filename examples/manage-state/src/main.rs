//! States shared by all workers, states that each worker owns, and states that a module brings
//! along with its router.
//!
//! Run it with `cargo run -p manage-state`, then try these in another terminal. It listens on
//! `127.0.0.1:9527`.
//!
//! ```sh
//! curl 127.0.0.1:9527/
//! curl 127.0.0.1:9527/visits            # the visits of all workers
//!
//! curl -X PUT -d 'blue' 127.0.0.1:9527/kv/color
//! curl 127.0.0.1:9527/kv/color
//! curl 127.0.0.1:9527/kv/size           # 404
//!
//! curl 127.0.0.1:9527/metrics           # each worker counts its own reports
//! curl 127.0.0.1:9527/stats             # the keys of all workers, and the ones this worker wrote
//! ```
//!
//! Each curl opens a connection, and connections go to the workers in turn. The login counter
//! belongs to each worker, so check it over the same connection:
//!
//! ```sh
//! curl 127.0.0.1:9527/auth/login 127.0.0.1:9527/auth/stats    # login #1, then 1 login(s)
//! ```

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, RwLock},
    thread::{self, ThreadId},
};

use http::StatusCode;
use monet::{Next, Path, Request, Response, Router, States, get, response::Result};
use serde::Deserialize;

struct Config {
    name: &'static str,
    worker: ThreadId,
}

impl Config {
    async fn load() -> Self {
        Self {
            name: "monet",
            worker: thread::current().id(),
        }
    }
}

struct Greeting(&'static str);

#[derive(Clone, Default)]
struct Visits(Arc<Mutex<BTreeMap<String, u64>>>);

async fn home(_req: Request, greeting: &Greeting, config: &Config) -> String {
    format!("{} from {}", greeting.0, config.name)
}

async fn visits(_req: Request, visits: &Visits) -> String {
    let paths = visits.0.lock().unwrap();
    format!("{} visit(s): {:?}", paths.values().sum::<u64>(), paths)
}

async fn track(req: Request, next: Next<'_>, visits: &Visits) -> Response {
    *visits
        .0
        .lock()
        .unwrap()
        .entry(req.uri().path().to_string())
        .or_default() += 1;
    next.run(req).await
}

struct Store {
    kv: Arc<RwLock<HashMap<String, String>>>,
    written_here: RefCell<Vec<String>>,
}

#[derive(Deserialize)]
struct Key {
    key: String,
}

async fn read(req: Request, store: &Store) -> Result<(StatusCode, String)> {
    let Path(Key { key }) = req.path()?;
    let value = store.kv.read().unwrap().get(&key).cloned();
    Ok(match value {
        Some(value) => (StatusCode::OK, value),
        None => (StatusCode::NOT_FOUND, format!("no key `{key}`")),
    })
}

async fn write(req: Request, store: &Store) -> Result<String> {
    let Path(Key { key }) = req.path()?;
    let value = String::from_utf8_lossy(&req.into_bytes().await?).into_owned();
    store.written_here.borrow_mut().push(key.clone());
    let old = store.kv.write().unwrap().insert(key.clone(), value);
    Ok(match old {
        Some(_) => format!("updated `{key}`"),
        None => format!("created `{key}`"),
    })
}

async fn stats(_req: Request, config: &Config, visits: &Visits, store: &Store) -> String {
    format!(
        "all workers: {} visit(s), {} key(s)\n{:?}: wrote {:?}\n",
        visits.0.lock().unwrap().values().sum::<u64>(),
        store.kv.read().unwrap().len(),
        config.worker,
        store.written_here.borrow(),
    )
}

mod auth {
    use std::cell::Cell;

    use monet::{Request, Router, States, get};

    #[derive(Default)]
    struct AuthState {
        logins: Cell<u64>,
    }

    async fn login(_req: Request, auth: &AuthState) -> String {
        auth.logins.set(auth.logins.get() + 1);
        format!("login #{}", auth.logins.get())
    }

    async fn stats(_req: Request, auth: &AuthState) -> String {
        format!("{} login(s)", auth.logins.get())
    }

    pub fn router() -> Router {
        Router::new()
            .at("/login", get(login))
            .at("/stats", get(stats))
    }

    pub fn states() -> States {
        States::new().add(AuthState::default())
    }
}

mod metrics {
    use std::cell::Cell;

    use monet::{Request, Router, States, get};

    #[derive(Default)]
    struct MetricsState {
        reports: Cell<u64>,
    }

    async fn report(_req: Request, metrics: &MetricsState) -> String {
        metrics.reports.set(metrics.reports.get() + 1);
        format!("report #{}", metrics.reports.get())
    }

    pub fn router() -> Router {
        Router::new().at("/metrics", get(report))
    }

    pub fn states() -> States {
        States::new().add(MetricsState::default())
    }
}

fn main() {
    let all_visits = Visits::default();
    let kv = Arc::new(RwLock::new(HashMap::new()));

    monet::Server::new(async move || {
        let router = Router::new()
            .at("/", get(home))
            .at("/visits", get(visits))
            .at("/kv/{key}", get(read).put(write))
            .at("/stats", get(stats))
            .nest("/auth", auth::router())
            .merge(metrics::router())
            .wrap(track);

        let store = Store {
            kv: Arc::clone(&kv),
            written_here: RefCell::default(),
        };

        let states = States::new()
            .add(Config::load().await)
            .add(Greeting("hello"))
            .add(all_visits.clone())
            .add(store)
            .merge(auth::states())
            .merge(metrics::states());
        (router, states)
    })
    .bind("127.0.0.1:9527")
    .run();
}
