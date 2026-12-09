use std::cell::{Cell, RefCell};

use http::{HeaderValue, StatusCode};
use monet::{
    IntoResponse, Middleware, Next, Request, Response, ResponseFut, Router, State, get,
    state::StateType,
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
    fn transform<'a>(&'a self, req: Request, next: Next<'a>) -> ResponseFut<'a> {
        Box::pin(async move {
            let tokens = next.state.expect::<Tokens>();
            let token = req.headers().get("token").and_then(|v| v.to_str().ok());
            match token {
                Some(token) if tokens.0.contains(&token) => next.run(req).await,
                _ => (StatusCode::UNAUTHORIZED, "missing or wrong token").into_response(),
            }
        })
    }

    fn required_state(&self) -> Vec<StateType> {
        vec![StateType::of::<Tokens>()]
    }
}

/// A middleware as another crate would provide it. It keeps its data in states of its own types,
/// which the app adds, and lists them in `required_state`.
mod rate_limit {
    use std::{
        cell::RefCell,
        collections::HashMap,
        net::IpAddr,
        time::{Duration, Instant},
    };

    use http::StatusCode;
    use monet::{IntoResponse, Middleware, Next, Request, ResponseFut, state::StateType};

    const WINDOW: Duration = Duration::from_secs(60);

    /// How many requests a client can send in each minute.
    pub struct Limit(pub u32);

    /// When each client's current minute started, and how many requests it sent since then.
    #[derive(Default)]
    pub struct Usage(RefCell<HashMap<Option<IpAddr>, (Instant, u32)>>);

    pub struct RateLimit;

    impl Middleware for RateLimit {
        fn transform<'a>(&'a self, req: Request, next: Next<'a>) -> ResponseFut<'a> {
            Box::pin(async move {
                let limit = next.state.expect::<Limit>();
                let usage = next.state.expect::<Usage>();
                let client = req.peer_addr().map(|addr| addr.ip());
                let allowed = {
                    let mut usage = usage.0.borrow_mut();
                    let (start, count) = usage.entry(client).or_insert((Instant::now(), 0));
                    if start.elapsed() >= WINDOW {
                        *start = Instant::now();
                        *count = 0;
                    }
                    *count += 1;
                    *count <= limit.0
                };
                if allowed {
                    next.run(req).await
                } else {
                    (StatusCode::TOO_MANY_REQUESTS, "too many requests").into_response()
                }
            })
        }

        // So that an app without one of them doesn't start, and the message names both.
        fn required_state(&self) -> Vec<StateType> {
            vec![StateType::of::<Limit>(), StateType::of::<Usage>()]
        }
    }
}

async fn limited(_req: Request) -> &'static str {
    "within the limit"
}

async fn private(_req: Request) -> &'static str {
    "private"
}

async fn stats(_req: Request, hits: &Hits, log: &AuditLog) -> String {
    format!("{} hit(s)\n{:#?}", hits.0.get(), log.0.borrow())
}

async fn panics(_req: Request) -> String {
    panic!("boom")
}

fn main() {
    tracing_subscriber::fmt().init();

    monet::Server::new(|| {
        let order = Router::new()
            .at("/order", get(handler))
            .wrap(inner)
            .wrap(outer)
            .at("/order/skipped", get(handler));

        let secured = Router::new()
            .at("/private", get(private))
            .at("/private/stats", get(stats))
            .wrap(audit)
            .wrap(count)
            .wrap(RequireToken);

        let rate_limited = Router::new()
            .at("/limited", get(limited))
            .wrap(rate_limit::RateLimit);

        let router = Router::new()
            .merge(order)
            .merge(secured)
            .merge(rate_limited)
            .at("/panic", get(panics))
            .wrap(log);

        let state = State::new()
            .add(Hits::default())
            .add(AuditLog::default())
            .add(Tokens(vec!["secret"]))
            .add(rate_limit::Limit(3))
            .add(rate_limit::Usage::default());
        (router, state)
    })
    .bind("127.0.0.1:9527")
    .workers(1)
    .run();
}
