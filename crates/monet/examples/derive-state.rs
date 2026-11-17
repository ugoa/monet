//! Handlers and a middleware that take different parts of the global state.
//!
//! `#[derive(monet::State)]` implements `Has<T>` for each field of `AppState`. A handler or a
//! middleware can then take just the part it needs, by type, and the router finds it. There is no
//! projection to write.
//!
//! Each field type may appear only once. Wrap a repeated type in its own newtype, or skip a field
//! with `#[state(skip)]`.
//!
//! Try:
//!   curl 0.0.0.0:9527/login
//!   curl 0.0.0.0:9527/requests
//!   curl 0.0.0.0:9527/greet
//!   curl 0.0.0.0:9527/summary

use std::cell::Cell;

use monet::{Chain, Request, Response, Router, get};

#[derive(Default)]
struct Auth {
    logins: Cell<u64>,
}

#[derive(Default)]
struct Counter {
    hits: Cell<u64>,
}

struct Greeting(&'static str);

#[derive(monet::State)]
struct AppState {
    auth: Auth,
    counter: Counter,
    greeting: Greeting,
}

// Takes only the `Auth` part.
async fn login(auth: &Auth) -> String {
    auth.logins.set(auth.logins.get() + 1);
    format!("login #{}", auth.logins.get())
}

// A middleware takes a part of the state too: `(Request, &Part, Chain)`. This one counts every
// request in the `Counter` part.
async fn count_requests(req: Request, counter: &Counter, chain: Chain<'_>) -> Response {
    counter.hits.set(counter.hits.get() + 1);
    chain.next(req).await
}

// Takes only the `Counter` part, and reads what the middleware wrote.
async fn requests(counter: &Counter) -> String {
    format!("{} request(s) so far", counter.hits.get())
}

// Takes the request and the `Greeting` part. The state comes after the request.
async fn greet(req: Request, greeting: &Greeting) -> String {
    format!("{} from {}", greeting.0, req.uri().path())
}

// Takes the whole state, and reads every part.
async fn summary(app: &AppState) -> String {
    format!(
        "{} login(s), {} request(s), greeting: {}",
        app.auth.logins.get(),
        app.counter.hits.get(),
        app.greeting.0
    )
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/login", get(login))
            .at("/requests", get(requests))
            .at("/greet", get(greet))
            .at("/summary", get(summary))
            .wrap_by(count_requests); // found by the type `Counter`

        let state = AppState {
            auth: Auth::default(),
            counter: Counter::default(),
            greeting: Greeting("hello"),
        };
        (router, state)
    })
    .bind(addr)
    .run()
}
