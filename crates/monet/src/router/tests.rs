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
