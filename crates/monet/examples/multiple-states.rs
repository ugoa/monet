//! Several independent states, found by type.
//!
//! The factory returns the router and the worker's states: `StateSet::new().with(a).with(b)`. The
//! states are a flat list. There is no root struct, no hierarchy, and no derive. A handler or a
//! middleware asks for what it needs by type: one state (`&Auth`), several at once, or none.
//!
//! The server checks, before it starts, that every state that a handler or middleware asks for was
//! added. If one is missing, it refuses to start and lists what is missing and who needs it.
//!
//! Each type may be added only once. Wrap a repeated type in its own newtype.
//!
//! Try:
//!   curl 0.0.0.0:9527/login
//!   curl 0.0.0.0:9527/whoami
//!   curl 0.0.0.0:9527/greet
//!   curl 0.0.0.0:9527/requests
//!   curl 0.0.0.0:9527/summary

use std::cell::Cell;

use monet::{Chain, Request, Response, Router, StateSet, get};

#[derive(Default)]
struct Auth {
    logins: Cell<u64>,
}

struct Session {
    user: &'static str,
}

#[derive(Default)]
struct Counter {
    hits: Cell<u64>,
}

struct Greeting(&'static str);

// Takes one state.
async fn login(_req: Request, auth: &Auth) -> String {
    auth.logins.set(auth.logins.get() + 1);
    format!("login #{}", auth.logins.get())
}

// Takes another state. `Session` is not part of `Auth`: the two are independent.
async fn whoami(_req: Request, session: &Session) -> String {
    format!("logged in as {}", session.user)
}

// Takes the request and a state. The request comes first.
async fn greet(req: Request, greeting: &Greeting) -> String {
    format!("{} from {}", greeting.0, req.uri().path())
}

// A middleware takes states too: `(Request, Chain, &T, ..)`. This one counts every request.
async fn count_requests(req: Request, chain: Chain<'_>, counter: &Counter) -> Response {
    counter.hits.set(counter.hits.get() + 1);
    chain.next(req).await
}

// Takes the state that the middleware wrote.
async fn requests(_req: Request, counter: &Counter) -> String {
    format!("{} request(s) so far", counter.hits.get())
}

// Takes three states at once. Up to four are allowed.
async fn summary(_req: Request, auth: &Auth, counter: &Counter, greeting: &Greeting) -> String {
    format!(
        "{} login(s), {} request(s), greeting: {}",
        auth.logins.get(),
        counter.hits.get(),
        greeting.0
    )
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/login", get(login))
            .at("/whoami", get(whoami))
            .at("/greet", get(greet))
            .at("/requests", get(requests))
            .at("/summary", get(summary))
            .wrap_by(count_requests);

        let states = StateSet::new()
            .with(Auth::default())
            .with(Session { user: "alice" })
            .with(Counter::default())
            .with(Greeting("hello"));
        (router, states)
    })
    .bind(addr)
    .run()
}
