//! The ways to define a middleware, the order in which middleware runs, and the routes each one
//! wraps.
//!
//! Run it with `cargo run -p define-middleware`, then try these in another terminal. It listens on
//! `0.0.0.0:9527`.
//!
//! ```sh
//! curl -i 0.0.0.0:9527/order            # stdout: GET /order, outer >, inner >, handler, inner <, outer <
//! curl -i 0.0.0.0:9527/order/skipped    # stdout: GET /order/skipped, handler
//!
//! curl 0.0.0.0:9527/private             # 401
//! curl -H 'token: secret' 0.0.0.0:9527/private
//! curl -H 'token: secret' 0.0.0.0:9527/private/stats
//!
//! curl -i 0.0.0.0:9527/panic            # 500, and the worker keeps serving
//! ```

use std::cell::{Cell, RefCell};

use http::{HeaderValue, StatusCode};
use monet::{
    CatchPanic, IntoResponse, Middleware, Next, Request, Response, ResponseFuture, Router, States,
    get, state::StateMetadata,
};

async fn log(req: Request, next: Next<'_>) -> Response {
    println!("{} {}", req.method(), req.uri());
    next.run(req).await
}

async fn handler(_req: Request) -> &'static str {
    println!("handler");
    "handler"
}

async fn inner(req: Request, next: Next<'_>) -> Response {
    println!("inner >");
    let resp = next.run(req).await;
    println!("inner <");
    resp
}

async fn outer(req: Request, next: Next<'_>) -> Response {
    println!("outer >");
    let mut resp = next.run(req).await;
    println!("outer <");
    resp.headers_mut()
        .insert("x-wrapped-by", HeaderValue::from_static("outer"));
    resp
}

fn order() -> Router {
    Router::new()
        .at("/order", get(handler))
        .wrap(inner)
        .wrap(outer)
        .at("/order/skipped", get(handler))
}

#[derive(Default)]
struct Hits(Cell<u64>);

#[derive(Default)]
struct AuditLog(RefCell<Vec<String>>);

struct Tokens(Vec<&'static str>);

async fn count(req: Request, next: Next<'_>, hits: &Hits) -> Response {
    hits.0.set(hits.0.get() + 1);
    next.run(req).await
}

async fn audit(req: Request, next: Next<'_>, hits: &Hits, log: &AuditLog) -> Response {
    let entry = format!("#{} {}", hits.0.get(), req.uri().path());
    log.0.borrow_mut().push(entry);
    next.run(req).await
}

struct RequireToken;

impl Middleware for RequireToken {
    fn transform<'a>(
        &'a self,
        states: &'a States,
        req: Request,
        next: Next<'a>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let tokens = states.expect::<Tokens>();
            let token = req.headers().get("token").and_then(|v| v.to_str().ok());
            match token {
                Some(token) if tokens.0.contains(&token) => next.run(req).await,
                _ => (StatusCode::UNAUTHORIZED, "missing or wrong token").into_response(),
            }
        })
    }

    fn need(&self, out: &mut Vec<StateMetadata>) {
        out.push(StateMetadata::of::<Tokens>());
    }
}

async fn private(_req: Request) -> &'static str {
    "private"
}

async fn stats(_req: Request, hits: &Hits, log: &AuditLog) -> String {
    format!("{} hit(s)\n{:#?}", hits.0.get(), log.0.borrow())
}

fn private_router() -> Router {
    Router::new()
        .at("/private", get(private))
        .at("/private/stats", get(stats))
        .wrap(audit)
        .wrap(count)
        .wrap(RequireToken)
}

async fn panics(_req: Request) -> String {
    panic!("boom")
}

fn panic_router() -> Router {
    Router::new().at("/panic", get(panics)).wrap(CatchPanic)
}

fn main() {
    monet::Server::new(|| {
        let router = Router::new()
            .merge(order())
            .merge(private_router())
            .merge(panic_router())
            .wrap(log);

        let states = States::new()
            .add(Hits::default())
            .add(AuditLog::default())
            .add(Tokens(vec!["secret"]));
        (router, states)
    })
    .bind("0.0.0.0:9527")
    .workers(1)
    .run();
}
