use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{self, CONTENT_TYPE, LOCATION},
};
use monet::{Form, Html, IntoResponse, Json, Redirect, Response};
use serde::Serialize;

#[derive(Serialize)]
struct Created {
    id: u32,
}

#[test]
fn a_status_tuple_keeps_the_headers_of_any_body() {
    let resp = (StatusCode::CREATED, Json(Created { id: 7 })).into_response();
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(resp.headers()[CONTENT_TYPE], "application/json");
}

#[test]
fn header_tuples_replace_the_bodys_headers_and_keep_repeated_ones() {
    let resp = ([(header::CONTENT_TYPE, "text/css")], "body {}").into_response();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[CONTENT_TYPE], "text/css");

    let resp = (
        StatusCode::ACCEPTED,
        [("set-cookie", "a=1"), ("set-cookie", "b=2")],
        Html("<p>hi</p>"),
    )
        .into_response();
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let cookies: Vec<_> = resp.headers().get_all(header::SET_COOKIE).iter().collect();
    assert_eq!(cookies, ["a=1", "b=2"]);
    assert_eq!(resp.headers()[CONTENT_TYPE], "text/html; charset=utf-8");

    let mut map = HeaderMap::new();
    map.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let resp = (map, "fresh").into_response();
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(resp.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
}

#[test]
fn headers_alone_are_a_response_with_an_empty_body() {
    let resp = (StatusCode::CREATED, [(header::LOCATION, "/items/7")]).into_response();
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(resp.headers()[header::LOCATION], "/items/7");
    assert_eq!(http_body::Body::size_hint(resp.body()).exact(), Some(0));

    let resp = [("x-a", "1"), ("x-a", "2")].into_response();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get_all("x-a").iter().count(), 2);
}

#[test]
fn an_invalid_header_is_a_server_error_even_with_another_status() {
    let resp = (StatusCode::CREATED, [("bad name", "x")], "body").into_response();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let resp = (StatusCode::CREATED, [("bad name", "x")]).into_response();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let resp = ([("x-ok", "bad\nvalue")], "body").into_response();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[test]
fn a_body_that_fails_to_serialize_is_a_server_error() {
    fn text(resp: Response) -> String {
        let body = monet::block_on(http_body_util::BodyExt::collect(resp.into_body()));
        String::from_utf8(body.unwrap().to_bytes().to_vec()).unwrap()
    }

    // JSON object keys must be strings.
    let map = std::collections::HashMap::from([((1, 2), "x")]);
    let resp = Json(map).into_response();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.headers()[CONTENT_TYPE], "text/plain; charset=utf-8");
    assert!(text(resp).starts_with("Failed to serialize the JSON response"));

    // A form is a list of pairs, so a bare number isn't one.
    let resp = Form(7).into_response();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(text(resp).starts_with("Failed to serialize the form response"));
}

#[test]
fn redirects_set_their_status_and_location() {
    for (redirect, status) in [
        (Redirect::to("/done"), StatusCode::SEE_OTHER),
        (Redirect::temporary("/done"), StatusCode::TEMPORARY_REDIRECT),
        (Redirect::permanent("/done"), StatusCode::PERMANENT_REDIRECT),
    ] {
        let resp = redirect.into_response();
        assert_eq!(resp.status(), status);
        assert_eq!(resp.headers()[LOCATION], "/done");
    }
    let resp = Redirect::to("/bad\nlocation").into_response();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}
