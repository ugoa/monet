use std::time::Duration;

use http::{Method, StatusCode, header};
use monet::{Request, Response, Router, middleware::Cors, router::get, test_util::TestClient};

async fn hello(_req: Request) -> &'static str {
    "hello"
}

fn send(client: &TestClient, method: Method, headers: &[(&'static str, &str)]) -> Response {
    let mut req = client.request(method, "/hello");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    monet::block_on(req)
}

fn client(cors: Cors) -> TestClient {
    TestClient::new(Router::new().at("/hello", get(hello)).wrap(cors))
}

const PREFLIGHT: [(&str, &str); 3] = [
    ("origin", "https://app.example"),
    ("access-control-request-method", "PUT"),
    ("access-control-request-headers", "content-type, x-token"),
];

#[test]
fn a_preflight_is_answered_even_on_a_route_without_options() {
    let cors = Cors::new()
        .allow_origins(["https://APP.example"])
        .allow_methods([Method::PUT])
        .allow_any_header()
        .max_age(Duration::from_secs(60));
    let resp = send(&client(cors), Method::OPTIONS, &PREFLIGHT);
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let headers = resp.headers();
    assert_eq!(
        headers["access-control-allow-origin"],
        "https://app.example"
    );
    assert_eq!(headers["access-control-allow-methods"], "PUT");
    assert_eq!(
        headers["access-control-allow-headers"],
        "content-type, x-token"
    );
    assert_eq!(headers["access-control-max-age"], "60");
    assert!(!headers.contains_key("access-control-allow-credentials"));
    let vary: Vec<_> = headers.get_all(header::VARY).iter().collect();
    assert_eq!(
        vary,
        [
            "origin",
            "access-control-request-method, access-control-request-headers"
        ]
    );
}

#[test]
fn an_origin_that_isnt_allowed_gets_no_cors_headers() {
    let client = client(Cors::new().allow_origins(["https://app.example"]));
    let evil = [("origin", "https://evil.example"), PREFLIGHT[1]];
    let resp = send(&client, Method::OPTIONS, &evil);
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(!resp.headers().contains_key("access-control-allow-origin"));

    let resp = send(&client, Method::GET, &evil[..1]);
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!resp.headers().contains_key("access-control-allow-origin"));
}

#[test]
fn a_simple_request_gets_the_cors_headers_on_the_routes_response() {
    let cors = Cors::new()
        .allow_origins(["https://app.example"])
        .allow_credentials()
        .expose_headers([header::ETAG]);
    let resp = send(&client(cors), Method::GET, &PREFLIGHT[..1]);
    assert_eq!(resp.status(), StatusCode::OK);
    let headers = resp.headers();
    assert_eq!(
        headers["access-control-allow-origin"],
        "https://app.example"
    );
    assert_eq!(headers["access-control-allow-credentials"], "true");
    assert_eq!(headers["access-control-expose-headers"], "etag");
    assert_eq!(headers["vary"], "origin");

    let resp = send(
        &client(Cors::new().allow_any_origin()),
        Method::GET,
        &PREFLIGHT[..1],
    );
    assert_eq!(resp.headers()["access-control-allow-origin"], "*");
    assert!(!resp.headers().contains_key("vary"));
}

#[test]
fn a_request_without_origin_passes_through() {
    let client = client(Cors::new().allow_any_origin());
    let resp = send(&client, Method::GET, &[]);
    assert!(!resp.headers().contains_key("access-control-allow-origin"));
    // Without a preflight, an unhandled method still gets its `405`.
    let resp = send(&client, Method::OPTIONS, &[]);
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[test]
#[should_panic(expected = "can't allow credentials for any origin")]
fn credentials_for_any_origin_panic() {
    let _ = Cors::new().allow_any_origin().allow_credentials();
}
