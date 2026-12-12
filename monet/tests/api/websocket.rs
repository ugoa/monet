use http::{Method, StatusCode};
use monet::{Body, Request};

fn handshake(method: Method, headers: &[(&'static str, &str)]) -> Request {
    let mut req = http::Request::builder().method(method).uri("/ws");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    req.body(Body::empty()).unwrap().into()
}

const VALID: [(&str, &str); 4] = [
    ("connection", "keep-alive, Upgrade"),
    ("upgrade", "WebSocket"),
    ("sec-websocket-version", "13"),
    ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
];

fn status(req: Request) -> StatusCode {
    req.into_websocket().err().map(|e| e.status()).unwrap()
}

#[test]
fn each_broken_part_of_a_handshake_has_its_own_status() {
    assert_eq!(
        status(handshake(Method::POST, &VALID)),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        status(handshake(Method::GET, &VALID[1..])),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(handshake(Method::GET, &[VALID[0], VALID[2], VALID[3]])),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(handshake(
            Method::GET,
            &[VALID[0], VALID[1], ("sec-websocket-version", "8"), VALID[3]]
        )),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(handshake(Method::GET, &VALID[..3])),
        StatusCode::BAD_REQUEST
    );
}

/// A handshake over HTTP/2, as the worker hands it to the router: a GET with the protocol.
#[cfg(feature = "http2")]
fn http2_handshake(protocol: Option<&'static str>, version: Option<&str>) -> Request {
    let mut req = handshake(Method::GET, &[]);
    *req.version_mut() = http::Version::HTTP_2;
    if let Some(version) = version {
        req.headers_mut()
            .insert("sec-websocket-version", version.parse().unwrap());
    }
    if let Some(protocol) = protocol {
        req.hyper_extensions_mut()
            .insert(hyper::ext::Protocol::from_static(protocol));
    }
    req
}

#[cfg(feature = "http2")]
#[test]
fn a_handshake_over_http2_needs_the_websocket_protocol_and_version_13_but_no_key() {
    // It passes the checks, and only lacks hyper's upgrade handle, which a test can't make.
    assert_eq!(
        status(http2_handshake(Some("websocket"), Some("13"))),
        StatusCode::UPGRADE_REQUIRED
    );
    assert_eq!(
        status(http2_handshake(Some("websocket"), Some("8"))),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(http2_handshake(Some("websocket"), None)),
        StatusCode::BAD_REQUEST
    );
    // Without the protocol, it is a plain GET, which lacks the headers of HTTP/1.1's handshake.
    assert_eq!(
        status(http2_handshake(None, Some("13"))),
        StatusCode::BAD_REQUEST
    );
}

#[test]
fn a_valid_handshake_without_hypers_upgrade_handle_needs_an_upgradable_connection() {
    assert_eq!(
        status(handshake(Method::GET, &VALID)),
        StatusCode::UPGRADE_REQUIRED
    );
}

#[test]
fn an_upgrade_error_found_in_an_error_chain_keeps_its_headers() {
    let err = handshake(Method::GET, &VALID)
        .into_websocket()
        .err()
        .unwrap();
    let err: Box<dyn std::error::Error + Send + Sync> = err.into();
    let resp = monet::error::find_rejection(&*err).unwrap();
    assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);
    assert_eq!(resp.headers()["sec-websocket-version"], "13");
    assert_eq!(resp.headers()["upgrade"], "websocket");
}
