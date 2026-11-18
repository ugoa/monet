//! curl 0.0.0.0:9527/
//! curl 0.0.0.0:9527/visits
//!
//! curl -X PUT -d 'blue' 0.0.0.0:9527/kv/color
//! curl 0.0.0.0:9527/kv/color
//! curl 0.0.0.0:9527/kv/size             # 404
//!
//! curl 0.0.0.0:9527/auth/login
//! curl 0.0.0.0:9527/auth/stats
//! curl 0.0.0.0:9527/metrics
//!
//! curl 0.0.0.0:9527/stats

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    thread::{self, ThreadId},
};

use http::StatusCode;
use monet::{Chain, Error, Path, Request, Response, Router, StateSet, get};
use serde::Deserialize;

// ---- one state built with `.await` ----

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

// ---- several independent states ----

struct Greeting(&'static str);

#[derive(Default)]
struct Visits {
    total: Cell<u64>,
    paths: RefCell<HashMap<String, u64>>,
}

async fn home(_req: Request, greeting: &Greeting, config: &Config) -> String {
    format!("{} from {}", greeting.0, config.name)
}

async fn visits(_req: Request, visits: &Visits) -> String {
    format!(
        "{} visit(s): {:?}",
        visits.total.get(),
        visits.paths.borrow()
    )
}

async fn track(req: Request, chain: Chain<'_>, visits: &Visits, store: &Store) -> Response {
    visits.total.set(visits.total.get() + 1);
    *visits
        .paths
        .borrow_mut()
        .entry(req.uri().path().to_string())
        .or_default() += 1;
    store.requests.fetch_add(1, Relaxed);
    chain.next(req).await
}

// ---- data shared by all workers, next to data local to one worker ----

struct Store {
    requests: Arc<AtomicU64>,
    kv: Arc<RwLock<HashMap<String, String>>>,
    written_here: RefCell<Vec<String>>,
}

#[derive(Deserialize)]
struct Key {
    key: String,
}

async fn read(req: Request, store: &Store) -> Result<(StatusCode, String), Error> {
    let Path(Key { key }) = req.path()?;
    let value = store.kv.read().unwrap().get(&key).cloned();
    Ok(match value {
        Some(value) => (StatusCode::OK, value),
        None => (StatusCode::NOT_FOUND, format!("no key `{key}`")),
    })
}

async fn write(req: Request, store: &Store) -> Result<String, Error> {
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
        "all workers: {} request(s), {} key(s)\n{:?}: {} visit(s), wrote {:?}\n",
        store.requests.load(Relaxed),
        store.kv.read().unwrap().len(),
        config.worker,
        visits.total.get(),
        store.written_here.borrow(),
    )
}

// ---- modules that bring their own router and states ----

mod auth {
    use std::cell::Cell;

    use monet::{Request, Router, StateSet, get};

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

    pub fn states() -> StateSet {
        StateSet::new().add(AuthState::default())
    }
}

mod metrics {
    use std::cell::Cell;

    use monet::{Request, Router, StateSet, get};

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

    pub fn states() -> StateSet {
        StateSet::new().add(MetricsState::default())
    }
}

fn main() {
    let requests = Arc::new(AtomicU64::new(0));
    let kv = Arc::new(RwLock::new(HashMap::new()));

    monet::Server::new(async move || {
        let router = Router::new()
            .at("/", get(home))
            .at("/visits", get(visits))
            .at("/kv/{key}", get(read).put(write))
            .at("/stats", get(stats))
            .nest("/auth", auth::router())
            .merge(metrics::router())
            .wrap_by(track);

        let store = Store {
            requests: Arc::clone(&requests),
            kv: Arc::clone(&kv),
            written_here: RefCell::default(),
        };

        let states = StateSet::new()
            .add(Config::load().await)
            .add(Greeting("hello"))
            .add(Visits::default())
            .add(store)
            .merge(auth::states())
            .merge(metrics::states());
        (router, states)
        // or (states, router)
    })
    .bind("0.0.0.0:9527")
    .run();
}
