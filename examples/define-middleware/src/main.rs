//! curl -i 0.0.0.0:9527/order            # stdout: GET /order, outer >, inner >, endpoint, inner <, outer <
//! curl -i 0.0.0.0:9527/order/skipped    # stdout: GET /order/skipped, endpoint
//!
//! curl 0.0.0.0:9527/private             # 401
//! curl -H 'token: secret' 0.0.0.0:9527/private
//! curl -H 'token: secret' 0.0.0.0:9527/private/stats
//!
//! curl -i 0.0.0.0:9527/panic            # 500, and the worker keeps serving

use std::cell::{Cell, RefCell};

use http::{HeaderValue, StatusCode};
use monet::{
    CatchPanic, Chain, IntoResponse, Middleware, Request, Response, Router, StateSet, get,
    handler::ResponseFuture, state::StateMetadata,
};

async fn log(req: Request, chain: Chain<'_>) -> Response {
    println!("{} {}", req.method(), req.uri());
    chain.next(req).await
}

// ---- order ----

async fn endpoint(_req: Request) -> &'static str {
    println!("endpoint");
    "endpoint"
}

async fn inner(req: Request, chain: Chain<'_>) -> Response {
    println!("inner >");
    let resp = chain.next(req).await;
    println!("inner <");
    resp
}

async fn outer(req: Request, chain: Chain<'_>) -> Response {
    println!("outer >");
    let mut resp = chain.next(req).await;
    println!("outer <");
    resp.headers_mut()
        .insert("x-wrapped-by", HeaderValue::from_static("outer"));
    resp
}

fn order() -> Router {
    Router::new()
        .at("/order", get(endpoint))
        .wrap_by(inner)
        .wrap_by(outer)
        .at("/order/skipped", get(endpoint))
}

// ---- with states, and as a type ----

#[derive(Default)]
struct Hits(Cell<u64>);

#[derive(Default)]
struct AuditLog(RefCell<Vec<String>>);

struct Tokens(Vec<&'static str>);

async fn count(req: Request, chain: Chain<'_>, hits: &Hits) -> Response {
    hits.0.set(hits.0.get() + 1);
    chain.next(req).await
}

async fn audit(req: Request, chain: Chain<'_>, hits: &Hits, log: &AuditLog) -> Response {
    let entry = format!("#{} {}", hits.0.get(), req.uri().path());
    log.0.borrow_mut().push(entry);
    chain.next(req).await
}

struct RequireToken;

impl Middleware for RequireToken {
    fn transform<'a>(
        &'a self,
        states: &'a StateSet,
        req: Request,
        chain: Chain<'a>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let tokens = states.expect::<Tokens>();
            let token = req.headers().get("token").and_then(|v| v.to_str().ok());
            match token {
                Some(token) if tokens.0.contains(&token) => chain.next(req).await,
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
        .wrap_by(audit)
        .wrap_by(count)
        .wrap_by(RequireToken)
}

// ---- built-in ----

async fn panics(_req: Request) -> String {
    panic!("boom")
}

fn panic_router() -> Router {
    Router::new().at("/panic", get(panics)).wrap_by(CatchPanic)
}

fn main() {
    monet::Server::new(|| {
        let router = Router::new()
            .merge(order())
            .merge(private_router())
            .merge(panic_router())
            .wrap_by(log);

        let states = StateSet::new()
            .add(Hits::default())
            .add(AuditLog::default())
            .add(Tokens(vec!["secret"]));
        (router, states)
    })
    .bind("0.0.0.0:9527")
    .workers(1)
    .run();
}
