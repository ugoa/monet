//! Merging modules that each have their own state, side by side at the same level.
//!
//! Each module is a router that is generic over the root state `S`, and asks for its part with a
//! bound (`S: Has<AuthState>`, `S: Has<MetricsState>`). A module cannot see the rest of `AppState`.
//! With `#[derive(monet::State)]` on the app state, a plain `.merge(..)` is enough. Unlike `nest`,
//! `merge` adds no path prefix.
//!
//! Try:
//!   curl 0.0.0.0:9527/
//!   curl 0.0.0.0:9527/login
//!   curl 0.0.0.0:9527/login
//!   curl 0.0.0.0:9527/metrics

use std::cell::Cell;

use monet::{Chain, Has, Request, Response, Router, get};

// ---- auth module: only knows `AuthState` ----

#[derive(Default)]
struct AuthState {
    logins: Cell<u64>,
}

async fn login(auth: &AuthState) -> String {
    auth.logins.set(auth.logins.get() + 1);
    format!("logged in (login #{})", auth.logins.get())
}

fn auth_router<S: Has<AuthState> + 'static>() -> Router<S> {
    Router::new().at("/login", get(login))
}

// ---- metrics module: only knows `MetricsState` ----

#[derive(Default)]
struct MetricsState {
    requests: Cell<u64>,
}

// Middleware of the metrics module, it only applies to this module's routes.
async fn count_requests(req: Request, metrics: &MetricsState, chain: Chain<'_>) -> Response {
    metrics.requests.set(metrics.requests.get() + 1);
    chain.next(req).await
}

async fn report(metrics: &MetricsState) -> String {
    format!(
        "{} request(s) to the metrics module",
        metrics.requests.get()
    )
}

fn metrics_router<S: Has<MetricsState> + 'static>() -> Router<S> {
    Router::new()
        .at("/metrics", get(report))
        .wrap_by(count_requests)
}


fn combined<S: Has<MetricsState> + Has<AuthState> + 'static>() -> Router<S> {
    Router::new()
        .at("/metrics1", get(report))
        .at("/login1", get(login))
        .wrap_by(count_requests)
}

// ---- the app ----

#[derive(Default, monet::State)]
struct AppState {
    auth: AuthState,
    metrics: MetricsState,
}

async fn home() -> &'static str {
    "home"
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(home))
            .merge(auth_router())
            .merge(combined())
            .merge(metrics_router());

        (router, AppState::default())
    })
    .bind(addr)
    .workers(1)
    .run()
}
