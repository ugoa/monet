use http::{HeaderValue, StatusCode};

use crate::{Chain, Request, Response, Router, get, post};

#[test]
#[should_panic(expected = "Overlapping route. Cannot add two endpoints that both handle `GET`")]
fn merge_test1() {
    let app5 = Router::<()>::new().at("/hi", get(hello));
    let app6 = Router::<()>::new().at("/hi", get(hi));
    app5.merge(app6);
}

#[test]
#[should_panic(expected = "Cannot merge two `Route`s of same path that both have a fallback")]
fn merge_test2() {
    let app3 = Router::<()>::new().at("/hello", get(hello).any(no_support));
    let app4 = Router::<()>::new().at("/hello", post(hi).any(no_support));
    app3.merge(app4);
}

#[test]
#[should_panic(expected = "Cannot merge two `Router`s that both have a fallback")]
fn merge_test3() {
    let app1 = Router::<()>::new().at("/hello", get(hello)).catch(notfound);
    let app2 = Router::<()>::new().at("/hi", get(hi)).catch(notfound);
    app1.merge(app2);
}

async fn hello(_req: Request) -> &'static str {
    "hello"
}

async fn hi(_req: Request) -> &'static str {
    "hello"
}

async fn notfound(_req: Request) -> (StatusCode, &'static str) {
    (StatusCode::NOT_FOUND, "Page not Found")
}

async fn no_support(_req: Request) -> String {
    format!("No support for {} METHOD at this route", _req.method())
}

#[test]
fn wrap_by_middleware_ok() {
    Router::<()>::new()
        .at("/", get(hello))
        .wrap_by(middleware_api);
}

async fn middleware_api(req: Request, chain: Chain<'_>) -> Response {
    let mut resp = chain.next(req).await;
    resp.headers_mut()
        .insert("mark", HeaderValue::from_static("modified"));
    resp
}

#[test]
fn nest_route_ok() {
    let app1 = Router::<()>::new().at("/world", get(hello)).catch(notfound);
    Router::<()>::new().nest("/hello", app1);
}

#[test]
fn nest_with_projects_state() {
    struct App {
        sub: Sub,
    }
    struct Sub;

    async fn sub_handler(_req: Request, _sub: &Sub) -> &'static str {
        "sub"
    }

    let sub: Router<Sub> = Router::new().at("/x", get(sub_handler));
    let _app: Router<App> = Router::new().nest_with("/sub", sub, |app: &App| &app.sub);

    let other: Router<Sub> = Router::new().at("/y", get(sub_handler));
    let _app: Router<App> = Router::new().merge_with(other, |app: &App| &app.sub);
}

#[test]
fn endpoint_forms_ok() {
    struct App;

    async fn nothing() -> &'static str {
        "nothing"
    }
    async fn request_only(_req: Request) -> &'static str {
        "request"
    }
    async fn state_only(_app: &App) -> &'static str {
        "state"
    }
    async fn request_and_state(_req: Request, _app: &App) -> &'static str {
        "both"
    }

    let _app: Router<App> = Router::new()
        .at("/nothing", get(nothing))
        .at("/request", get(request_only))
        .at("/state", get(state_only))
        .at("/both", get(request_and_state))
        .at("/closure", get(async || "closure"))
        .at(
            "/closure-state",
            get(async |_app: &App| "closure with state"),
        );
}

#[test]
fn wrap_by_with_gives_middleware_its_own_state() {
    use std::cell::Cell;

    use bytes::Bytes;
    use http::{HeaderMap, Method, Version};
    use http_body_util::{BodyExt, Full};

    use crate::{
        Middleware,
        body::Body,
        handler::ResponseFuture,
        request::{Extensions, Parts},
    };

    // The state type of a "plugin". The plugin knows nothing about `App`.
    struct Visits(Cell<u32>);

    // Plugin middleware 1: an `async fn` written against `Visits`.
    async fn count_visits(req: Request, visits: &Visits, chain: Chain<'_>) -> Response {
        visits.0.set(visits.0.get() + 1);
        chain.next(req).await
    }

    // Plugin middleware 2: a type that implements `Middleware<Visits>`.
    struct Tag;
    impl Middleware<Visits> for Tag {
        fn transform<'a>(
            &'a self,
            visits: &'a Visits,
            req: Request,
            chain: Chain<'a>,
        ) -> ResponseFuture<'a> {
            Box::pin(async move {
                let mut resp = chain.next(req).await;
                let seen = visits.0.get().to_string();
                resp.headers_mut()
                    .insert("x-visits", HeaderValue::from_str(&seen).unwrap());
                resp
            })
        }
    }

    // The app keeps the plugin's state in a field, and the handler can read it too.
    struct App {
        visits: Visits,
    }
    async fn handler(app: &App) -> String {
        format!("handler saw {}", app.visits.0.get())
    }

    let router: Router<App> = Router::new()
        .at("/", get(handler))
        .wrap_by_with(count_visits, |app: &App| &app.visits)
        .wrap_by_with(Tag, |app: &App| &app.visits); // the last one is the outermost
    let app = App {
        visits: Visits(Cell::new(0)),
    };

    let request = || Request {
        body: Body::new(Full::new(Bytes::new())),
        head: Parts {
            method: Method::GET,
            uri: "/".parse().unwrap(),
            version: Version::HTTP_11,
            headers: HeaderMap::new(),
        },
        extensions: Extensions::default(),
    };

    compio::runtime::Runtime::new().unwrap().block_on(async {
        for expected in 1..=3u32 {
            let resp = router.dispatch(&app, request()).await;
            let header = resp
                .headers()
                .get("x-visits")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            let body = resp.into_body().collect().await.unwrap().to_bytes();

            assert_eq!(header, expected.to_string());
            assert_eq!(body, format!("handler saw {expected}").as_bytes());
        }
    });
}
