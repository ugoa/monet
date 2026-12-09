use monet::{
    IntoResponse, Request,
    body::Body,
    cookie::{Cookie, SameSite, time::Duration},
};
use http::{StatusCode, header};

fn request(cookies: &[&str]) -> Request {
    let mut req = http::Request::get("/");
    for value in cookies {
        req = req.header(header::COOKIE, *value);
    }
    req.body(Body::empty()).unwrap().into()
}

#[test]
fn the_request_cookies_are_read_from_every_cookie_header() {
    let req = request(&["theme=dark; lang=en", "=broken", "session=abc; theme=light"]);
    let names: Vec<_> = req.cookies().map(|c| c.name().to_string()).collect();
    assert_eq!(names, ["theme", "lang", "session", "theme"]);
    assert_eq!(req.cookie("theme").unwrap().value(), "dark");
    assert_eq!(req.cookie("session").unwrap().value(), "abc");
    assert!(req.cookie("missing").is_none());
}

#[test]
fn cookies_in_a_tuple_become_set_cookie_headers() {
    let session = Cookie::build(("session", "abc"))
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(Duration::hours(1));
    let resp = (StatusCode::CREATED, session, "hi").into_response();
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(
        resp.headers()[header::SET_COOKIE],
        "session=abc; HttpOnly; SameSite=Lax; Max-Age=3600"
    );

    let gone = Cookie::build("session").removal().build();
    let resp = ([Cookie::new("a", "1"), gone], "bye").into_response();
    let values: Vec<_> = resp.headers().get_all(header::SET_COOKIE).iter().collect();
    assert_eq!(values.len(), 2);
    assert_eq!(values[0], "a=1");
    assert!(
        values[1]
            .to_str()
            .unwrap()
            .starts_with("session=; Max-Age=0")
    );
}

#[test]
fn cookies_alone_are_a_response_with_an_empty_body() {
    let resp = (StatusCode::NO_CONTENT, Cookie::new("theme", "dark")).into_response();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(resp.headers()[header::SET_COOKIE], "theme=dark");

    let resp = Cookie::build(("lang", "en")).path("/").into_response();
    assert_eq!(resp.headers()[header::SET_COOKIE], "lang=en; Path=/");

    let resp = [Cookie::new("a", "1"), Cookie::new("b", "2")].into_response();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get_all(header::SET_COOKIE).iter().count(), 2);
}

#[test]
fn a_cookie_that_isnt_a_valid_header_is_a_server_error() {
    let resp = (Cookie::new("a", "line\nbreak"), "hi").into_response();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let resp = (StatusCode::OK, Cookie::new("a", "line\nbreak")).into_response();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}
