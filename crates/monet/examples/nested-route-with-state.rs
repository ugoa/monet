//! A module with its own state, nested under a path prefix.
//!
//! `auth_router()` knows only `AuthState`. It is generic over the root state `S`, and asks for its
//! part with one bound: `S: Has<AuthState>`. Its handlers and its middleware take `&AuthState`, so
//! the module cannot touch anything else in `AppState`, and it can be reused in any app.
//!
//! The app puts `#[derive(monet::State)]` on its state, and then a plain `.nest(..)` is enough.
//!
//! Try: `curl 0.0.0.0:9527/ ; curl 0.0.0.0:9527/auth/login ; curl 0.0.0.0:9527/auth/stats`

use std::cell::Cell;

use monet::{Chain, Has, Request, Response, Router, get};

// ---- auth module: only knows `AuthState` ----

#[derive(Default)]
struct AuthState {
    logins: Cell<u64>,
    requests: Cell<u64>,
}

async fn login(auth: &AuthState) -> String {
    auth.logins.set(auth.logins.get() + 1);
    format!("logged in (login #{})", auth.logins.get())
}

async fn stats(auth: &AuthState) -> String {
    format!(
        "{} login(s), {} auth request(s)",
        auth.logins.get(),
        auth.requests.get()
    )
}

// A middleware of the auth module: also takes `&AuthState`. It only wraps this module's routes.
async fn count_auth_requests(req: Request, auth: &AuthState, chain: Chain<'_>) -> Response {
    auth.requests.set(auth.requests.get() + 1);
    chain.next(req).await
}

fn auth_router<S: Has<AuthState> + 'static>() -> Router<S> {
    Router::new()
        .at("/login", get(login))
        .at("/stats", get(stats))
        .wrap_by(count_auth_requests)
}

// ---- the app ----

#[derive(Default, monet::State)]
struct AppState {
    home_hits: Cell<u64>,
    auth: AuthState,
}

async fn home(app: &AppState) -> String {
    app.home_hits.set(app.home_hits.get() + 1);
    format!("home hit {} time(s)", app.home_hits.get())
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(home))
            .nest("/auth", auth_router());
        (router, AppState::default())
    })
    .bind(addr)
    .workers(1)
    .run()
}
