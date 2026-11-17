//! Merging routers that have their own state: `merge_with` borrows a part of the app state
//! for each merged router, so routes from different modules live side by side at the same
//! level (unlike `nest_with`, no path prefix is added).
//!
//! Each module is written against its own small state and cannot see the rest of `AppState`.
//!
//! Try:
//!   curl 0.0.0.0:9527/
//!   curl 0.0.0.0:9527/login
//!   curl 0.0.0.0:9527/login
//!   curl 0.0.0.0:9527/metrics

use std::cell::Cell;

use monet::{Chain, Request, Response, Router, get};

// ---- auth module: only knows `AuthState` ----

#[derive(Default)]
struct AuthState {
    logins: Cell<u64>,
}

async fn login(auth: &AuthState, _req: Request) -> String {
    auth.logins.set(auth.logins.get() + 1);
    format!("logged in (login #{})", auth.logins.get())
}

fn auth_router() -> Router<AuthState> {
    Router::new().at("/login", get(login))
}

// ---- metrics module: only knows `MetricsState` ----

#[derive(Default)]
struct MetricsState {
    requests: Cell<u64>,
}

// Middleware of the metrics module, it only applies to this module's routes.
async fn count_requests(metrics: &MetricsState, req: Request, chain: Chain<'_>) -> Response {
    metrics.requests.set(metrics.requests.get() + 1);
    chain.next(req).await
}

async fn report(metrics: &MetricsState, _req: Request) -> String {
    format!(
        "{} request(s) to the metrics module",
        metrics.requests.get()
    )
}

fn metrics_router() -> Router<MetricsState> {
    Router::new()
        .at("/metrics", get(report))
        .wrap_by(count_requests)
}

// ---- the app ----

#[derive(Default)]
struct AppState {
    auth: AuthState,
    metrics: MetricsState,
}

async fn home(_app: &AppState, _req: Request) -> &'static str {
    "home"
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(home))
            .merge_with(auth_router(), |app: &AppState| &app.auth)
            .merge_with(metrics_router(), |app: &AppState| &app.metrics);
        (router, AppState::default())
    })
    .bind(addr)
    .workers(1)
    .run()
}
