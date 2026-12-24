use http::{Method, StatusCode};
use http_body_util::BodyExt;
use monet::{Request, Router, middleware::Csrf, router::post, test_util::TestClient};

async fn hello(_req: Request) -> &'static str {
    "hello"
}

fn client(csrf: Csrf) -> TestClient {
    TestClient::new(
        Router::new()
            .at("/hello", post(hello).get(hello))
            .wrap(csrf),
    )
}

fn status(client: &TestClient, method: Method, headers: &[(&'static str, &str)]) -> StatusCode {
    let mut req = client.request(method, "/hello");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    monet::block_on(req).status()
}

const OK: StatusCode = StatusCode::OK;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;

#[test]
fn a_request_from_another_site_is_refused() {
    let client = client(Csrf::new());
    let cases: [(&[_], _); 12] = [
        (&[("sec-fetch-site", "same-origin")], OK),
        (&[("sec-fetch-site", "none")], OK),
        (&[("sec-fetch-site", "cross-site")], FORBIDDEN),
        (&[("sec-fetch-site", "same-site")], FORBIDDEN),
        // A browser without `Sec-Fetch-Site`.
        (&[("origin", "https://a.com"), ("host", "a.com")], OK),
        (&[("origin", "https://A.com"), ("host", "a.COM")], OK),
        (
            &[("origin", "https://evil.com"), ("host", "a.com")],
            FORBIDDEN,
        ),
        (&[("origin", "null"), ("host", "a.com")], FORBIDDEN),
        // An empty header counts as a missing one.
        (&[("origin", "")], OK),
        (&[("origin", ""), ("sec-fetch-site", "")], OK),
        (
            &[("origin", ""), ("sec-fetch-site", "cross-site")],
            FORBIDDEN,
        ),
        (
            &[("sec-fetch-site", ""), ("origin", "https://evil.com")],
            FORBIDDEN,
        ),
    ];
    for (headers, expected) in cases {
        assert_eq!(
            status(&client, Method::POST, headers),
            expected,
            "{headers:?}"
        );
    }
}

#[test]
fn a_request_without_either_header_passes() {
    assert_eq!(status(&client(Csrf::new()), Method::POST, &[]), OK);
}

#[test]
fn safe_methods_pass_from_any_site() {
    let client = client(Csrf::new());
    let cross = [("sec-fetch-site", "cross-site")];
    assert_eq!(status(&client, Method::GET, &cross), OK);
    assert_eq!(status(&client, Method::HEAD, &cross), OK);
    assert_eq!(status(&client, Method::POST, &cross), FORBIDDEN);
}

#[test]
fn an_allowed_origin_passes_without_regard_to_case() {
    let client = client(Csrf::new().allow_origins(["https://APP.a.com"]));
    let cases: [(&[_], _); 4] = [
        (
            &[
                ("sec-fetch-site", "cross-site"),
                ("origin", "https://app.a.com"),
            ],
            OK,
        ),
        (&[("origin", "https://app.a.com"), ("host", "a.com")], OK),
        (
            &[
                ("sec-fetch-site", "cross-site"),
                ("origin", "https://b.com"),
            ],
            FORBIDDEN,
        ),
        (&[("sec-fetch-site", "cross-site")], FORBIDDEN),
    ];
    for (headers, expected) in cases {
        assert_eq!(
            status(&client, Method::POST, headers),
            expected,
            "{headers:?}"
        );
    }
}

#[test]
fn a_refused_request_says_why() {
    let client = client(Csrf::new());
    let req = client
        .request(Method::POST, "/hello")
        .header("sec-fetch-site", "cross-site");
    let body = monet::block_on(async { req.await.into_body().collect().await.unwrap() });
    assert_eq!(body.to_bytes(), "Cross-Origin request detected");
}

#[test]
#[should_panic(expected = "`https://app.a.com/` isn't a valid origin")]
fn an_origin_with_a_path_panics() {
    let _ = Csrf::new().allow_origins(["https://app.a.com/"]);
}
