//! Modules with their own state: `nest_with` borrows a part of the app state for a sub-router.
//!
//! `auth_router()` is written against `AuthState` only. It neither knows nor can touch
//! anything else in `AppState`, and it is testable/reusable on its own.
//!
//! Try: `curl 0.0.0.0:9527/ ; curl 0.0.0.0:9527/auth/login ; curl 0.0.0.0:9527/auth/stats`

use std::cell::Cell;

use monet::{Chain, Request, Response, Router, get};

// ---- auth module: only knows `AuthState` ----

#[derive(Default)]
struct AuthState {
    logins: Cell<u64>,
    requests: Cell<u64>,
}

async fn login(auth: &AuthState, _req: Request) -> String {
    auth.logins.set(auth.logins.get() + 1);
    format!("logged in (login #{})", auth.logins.get())
}

async fn stats(auth: &AuthState, _req: Request) -> String {
    format!(
        "{} login(s), {} auth request(s)",
        auth.logins.get(),
        auth.requests.get()
    )
}

// A middleware of the auth module: also gets `&AuthState`.
async fn count_auth_requests(auth: &AuthState, req: Request, chain: Chain<'_>) -> Response {
    auth.requests.set(auth.requests.get() + 1);
    chain.next(req).await
}

fn auth_router() -> Router<AuthState> {
    Router::new()
        .at("/login", get(login))
        .at("/stats", get(stats))
        .wrap_by(count_auth_requests)
}

// ---- the app ----

#[derive(Default)]
struct AppState {
    home_hits: Cell<u64>,
    auth: AuthState,
}

async fn home(app: &AppState, _req: Request) -> String {
    app.home_hits.set(app.home_hits.get() + 1);
    format!("home hit {} time(s)", app.home_hits.get())
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router =
            Router::new()
                .at("/", get(home))
                .nest_with("/auth", auth_router(), |app: &AppState| &app.auth);
        (router, AppState::default())
    })
    .bind(addr)
    .workers(1)
    .run()
}
