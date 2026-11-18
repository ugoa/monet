//! A module with its own state, nested under a path prefix.
//!
//! `auth_router()` is an ordinary function that returns a `Router`. Its handlers and its
//! middleware ask for `&AuthState`, so the module needs nothing else, and it can be reused in any
//! app that adds an `AuthState` to its states. The app nests it with a plain `.nest(..)`.
//!
//! Try: `curl 0.0.0.0:9527/ ; curl 0.0.0.0:9527/auth/login ; curl 0.0.0.0:9527/auth/stats`

use std::cell::Cell;

use monet::{Chain, Request, Response, Router, StateSet, get};

// ---- auth module: only knows `AuthState` ----

#[derive(Default)]
struct AuthState {
    logins: Cell<u64>,
    requests: Cell<u64>,
}

async fn login(_req: Request, auth: &AuthState) -> String {
    auth.logins.set(auth.logins.get() + 1);
    format!("logged in (login #{})", auth.logins.get())
}

async fn stats(_req: Request, auth: &AuthState) -> String {
    format!(
        "{} login(s), {} auth request(s)",
        auth.logins.get(),
        auth.requests.get()
    )
}

// A middleware of the auth module: also takes `&AuthState`. It only wraps this module's routes.
async fn count_auth_requests(req: Request, chain: Chain<'_>, auth: &AuthState) -> Response {
    auth.requests.set(auth.requests.get() + 1);
    chain.next(req).await
}

fn auth_router() -> Router {
    Router::new()
        .at("/login", get(login))
        .at("/stats", get(stats))
        .wrap_by(count_auth_requests)
}

// ---- the app ----

#[derive(Default)]
struct HomeState {
    hits: Cell<u64>,
}

async fn home(_req: Request, home: &HomeState) -> String {
    home.hits.set(home.hits.get() + 1);
    format!("home hit {} time(s)", home.hits.get())
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(home))
            .nest("/auth", auth_router());

        // The states are a flat list: the app's own, and the module's.
        let states = StateSet::new()
            .with(HomeState::default())
            .with(AuthState::default());
        (router, states)
    })
    .bind(addr)
    .workers(1)
    .run()
}
