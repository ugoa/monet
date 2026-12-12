use http::{HeaderValue, StatusCode};
use monet::{IntoResponse, Next, Request, Response, Router, State, router::get};

async fn handler(_req: Request) -> &'static str {
    println!("handler");
    "handler\n"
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

struct Tokens(Vec<&'static str>);

async fn require_token(req: Request, next: Next<'_>, tokens: &Tokens) -> Response {
    let token = req.headers().get("token").and_then(|v| v.to_str().ok());
    match token {
        Some(token) if tokens.0.contains(&token) => next.run(req).await,
        _ => (StatusCode::UNAUTHORIZED, "missing or wrong token\n").into_response(),
    }
}

/// A middleware as another crate would provide it, with states of its own types.
mod rate_limit {
    use std::{
        cell::RefCell,
        collections::HashMap,
        net::IpAddr,
        time::{Duration, Instant},
    };

    use http::StatusCode;
    use monet::{IntoResponse, Middleware, Next, Request, ResponseFut, StateType};

    /// How many requests a client can send each minute.
    pub struct Limit(pub u32);

    #[derive(Default)]
    pub struct Usage(RefCell<HashMap<Option<IpAddr>, (Instant, u32)>>);

    pub struct RateLimit;

    impl Middleware for RateLimit {
        fn transform<'a>(&'a self, req: Request, next: Next<'a>) -> ResponseFut<'a> {
            Box::pin(async move {
                let limit = next.state.expect::<Limit>();
                let usage = next.state.expect::<Usage>();
                let allowed = {
                    let mut usage = usage.0.borrow_mut();
                    let client = req.peer_addr().map(|addr| addr.ip());
                    let (start, count) = usage.entry(client).or_insert((Instant::now(), 0));
                    if start.elapsed() >= Duration::from_secs(60) {
                        *start = Instant::now();
                        *count = 0;
                    }
                    *count += 1;
                    *count <= limit.0
                };
                if allowed {
                    next.run(req).await
                } else {
                    (StatusCode::TOO_MANY_REQUESTS, "too many requests\n").into_response()
                }
            })
        }

        fn required_state(&self) -> Vec<StateType> {
            vec![StateType::of::<Limit>(), StateType::of::<Usage>()]
        }
    }
}

fn main() {
    tracing_subscriber::fmt().init();

    monet::Server::new(|| {
        let order = Router::new()
            .at("/order", get(handler))
            .wrap(inner)
            .wrap(outer)
            .at("/order/skipped", get(handler));
        let private = Router::new()
            .at("/private", get(async |_req: Request| "private\n"))
            .wrap(require_token);
        let limited = Router::new()
            .at("/limited", get(async |_req: Request| "within the limit\n"))
            .wrap(rate_limit::RateLimit);

        let router = Router::new().merge(order).merge(private).merge(limited);
        let state = State::new()
            .add(Tokens(vec!["secret"]))
            .add(rate_limit::Limit(3))
            .add(rate_limit::Usage::default());
        (router, state)
    })
    .bind("127.0.0.1:9527")
    .workers(1)
    .run();
}
