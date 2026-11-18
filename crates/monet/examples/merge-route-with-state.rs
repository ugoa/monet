//! Merging modules that each have their own state, side by side at the same level.
//!
//! Each module is an ordinary function that returns a `Router`, and its handlers ask for their own
//! state by type: `&AuthState`, `&MetricsState`. A module cannot see the states of the others. The
//! app merges them with a plain `.merge(..)`, which, unlike `nest`, adds no path prefix, and adds
//! one state for each module to its `StateSet`.
//!
//! Try:
//!   curl 0.0.0.0:9527/
//!   curl 0.0.0.0:9527/login
//!   curl 0.0.0.0:9527/login
//!   curl 0.0.0.0:9527/metrics

use std::cell::Cell;

use monet::{Chain, Request, Response, Router, StateSet, get};

// ---- auth module: only knows `AuthState` ----

#[derive(Default)]
struct AuthState {
    logins: Cell<u64>,
}

async fn login(_req: Request, auth: &AuthState) -> String {
    auth.logins.set(auth.logins.get() + 1);
    format!("logged in (login #{})", auth.logins.get())
}

fn auth_router() -> Router {
    Router::new().at("/login", get(login))
}

// ---- metrics module: only knows `MetricsState` ----

#[derive(Default)]
struct MetricsState {
    requests: Cell<u64>,
}

// Middleware of the metrics module, it only applies to this module's routes.
async fn count_requests(req: Request, chain: Chain<'_>, metrics: &MetricsState) -> Response {
    metrics.requests.set(metrics.requests.get() + 1);
    chain.next(req).await
}

async fn report(_req: Request, metrics: &MetricsState) -> String {
    format!(
        "{} request(s) to the metrics module",
        metrics.requests.get()
    )
}

fn metrics_router() -> Router {
    Router::new()
        .at("/metrics", get(report))
        .wrap_by(count_requests)
}

// ---- the app ----

async fn home(_req: Request) -> &'static str {
    "home"
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(home))
            .merge(auth_router())
            .merge(metrics_router());

        let states = StateSet::new()
            .with(AuthState::default())
            .with(MetricsState::default());
        (router, states)
    })
    .bind(addr)
    .workers(1)
    .run()
}
