use std::{
    cell::Cell,
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use monet::{Next, Request, Response, Router, State, router::get};

struct Config {
    name: String,
}

impl Config {
    async fn load() -> Self {
        Self {
            name: "monet".to_owned(),
        }
    }
}

/// Shared by all workers: each worker's state holds a clone of the same map.
#[derive(Clone, Default)]
struct Visits(Arc<Mutex<BTreeMap<String, u64>>>);

/// Owned by one worker, so it needs no lock.
#[derive(Default)]
struct Served(Cell<u64>);

async fn track(req: Request, next: Next<'_>, visits: &Visits, served: &Served) -> Response {
    *visits
        .0
        .lock()
        .unwrap()
        .entry(req.uri().path().to_owned())
        .or_default() += 1;
    served.0.set(served.0.get() + 1);
    next.run(req).await
}

async fn home(_req: Request, config: &Config) -> String {
    format!("hello from {}\n", config.name)
}

async fn stats(_req: Request, visits: &Visits, served: &Served) -> String {
    let visits = visits.0.lock().unwrap();
    format!(
        "all workers: {visits:?}\nthis worker: {} request(s)\n",
        served.0.get()
    )
}

/// A module that brings its own routes and the state they need.
mod auth {
    use std::cell::Cell;

    use monet::{Request, Router, State, router::get};

    #[derive(Default)]
    struct Logins(Cell<u64>);

    async fn login(_req: Request, logins: &Logins) -> String {
        logins.0.set(logins.0.get() + 1);
        format!("login #{} on this worker\n", logins.0.get())
    }

    pub fn router() -> Router {
        Router::new().at("/login", get(login))
    }

    pub fn state() -> State {
        State::new().add(Logins::default())
    }
}

fn main() {
    tracing_subscriber::fmt().init();

    let visits = Visits::default();
    monet::Server::new(async move || {
        let router = Router::new()
            .at("/", get(home))
            .at("/stats", get(stats))
            .nest("/auth", auth::router())
            .wrap(track);
        let state = State::new()
            .add(Config::load().await)
            .add(visits.clone())
            .add(Served::default())
            .merge(auth::state());
        (router, state)
    })
    .bind("127.0.0.1:9527")
    .workers(2)
    .run();
}
