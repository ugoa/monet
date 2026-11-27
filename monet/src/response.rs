use std::{borrow::Cow, fmt::Display, pin::Pin};

use bytes::{BufMut, Bytes, BytesMut};
use http::{
    HeaderMap, HeaderName, HeaderValue, Response as HttpResponse, StatusCode,
    header::{CONTENT_TYPE, LOCATION},
};
use serde::Serialize;

use crate::{
    BoxError, Form, Json,
    body::Body,
    error::reject,
    types::{Html, Redirect},
};

pub type Response<T = Body> = HttpResponse<T>;

pub type ResponseFut<'a> = Pin<Box<dyn Future<Output = Response> + 'a>>;

pub trait IntoResponse {
    #[must_use]
    fn into_response(self) -> Response;
}

impl<B> IntoResponse for Response<B>
where
    B: http_body::Body<Data = Bytes> + 'static,
    B::Error: Into<BoxError>,
{
    fn into_response(self) -> Response {
        self.map(Body::new)
    }
}

impl IntoResponse for Body {
    fn into_response(self) -> Response {
        Response::new(self)
    }
}

impl IntoResponse for Cow<'static, str> {
    fn into_response(self) -> Response {
        let mut res = Response::new(Body::new(http_body_util::Full::from(self)));
        res.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static(mime::TEXT_PLAIN_UTF_8.as_ref()),
        );
        res
    }
}

impl IntoResponse for String {
    fn into_response(self) -> Response {
        Cow::<'static, str>::Owned(self).into_response()
    }
}

impl IntoResponse for &'static str {
    fn into_response(self) -> Response {
        Cow::Borrowed(self).into_response()
    }
}

impl IntoResponse for Box<str> {
    fn into_response(self) -> Response {
        String::from(self).into_response()
    }
}

impl<R: IntoResponse> IntoResponse for (StatusCode, R) {
    fn into_response(self) -> Response {
        let mut resp = self.1.into_response();
        if !resp.status().is_server_error() {
            *resp.status_mut() = self.0;
        }
        resp
    }
}

/// Headers that a handler adds to its response, in a tuple: `(headers, body)` or
/// `(status, headers, body)`. They replace the body's headers of the same name, such as its
/// `Content-Type`; a name that appears more than once, such as `Set-Cookie`, keeps every value.
pub trait IntoHeaders {
    /// The headers, or why one of them isn't a valid header.
    fn into_headers(self) -> Result<HeaderMap, String>;
}

impl IntoHeaders for HeaderMap {
    fn into_headers(self) -> Result<HeaderMap, String> {
        Ok(self)
    }
}

/// Pairs of a name and a value, such as `[(header::CACHE_CONTROL, "no-store")]`. A name or a
/// value that isn't valid makes the response a `500`.
impl<K, V, const N: usize> IntoHeaders for [(K, V); N]
where
    K: TryInto<HeaderName>,
    K::Error: Display,
    V: TryInto<HeaderValue>,
    V::Error: Display,
{
    fn into_headers(self) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::with_capacity(N);
        for (name, value) in self {
            let name = name
                .try_into()
                .map_err(|e| format!("invalid response header name: {e}"))?;
            let value = value
                .try_into()
                .map_err(|e| format!("invalid value for the response header `{name}`: {e}"))?;
            headers.append(name, value);
        }
        Ok(headers)
    }
}

/// Headers alone are a response with an empty body, so a status can go in front of them:
/// `(StatusCode::CREATED, [(header::LOCATION, "/items/7")])`.
impl<K, V, const N: usize> IntoResponse for [(K, V); N]
where
    K: TryInto<HeaderName>,
    K::Error: Display,
    V: TryInto<HeaderValue>,
    V::Error: Display,
{
    fn into_response(self) -> Response {
        with_headers(().into_response(), self)
    }
}

/// Adds `headers` to `resp`, replacing its values for the same names.
pub(crate) fn with_headers(mut resp: Response, headers: impl IntoHeaders) -> Response {
    match headers.into_headers() {
        Ok(headers) => {
            resp.headers_mut().extend(headers);
            resp
        }
        Err(e) => reject(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

impl<H: IntoHeaders, R: IntoResponse> IntoResponse for (H, R) {
    fn into_response(self) -> Response {
        with_headers(self.1.into_response(), self.0)
    }
}

impl<H: IntoHeaders, R: IntoResponse> IntoResponse for (StatusCode, H, R) {
    fn into_response(self) -> Response {
        let mut resp = with_headers(self.2.into_response(), self.1);
        if !resp.status().is_server_error() {
            *resp.status_mut() = self.0;
        }
        resp
    }
}

impl IntoResponse for StatusCode {
    fn into_response(self) -> Response {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = self;
        res
    }
}

impl IntoResponse for () {
    fn into_response(self) -> Response {
        Response::new(Body::empty())
    }
}

impl IntoResponse for Bytes {
    fn into_response(self) -> Response {
        let mut res = Response::new(Body::new(http_body_util::Full::from(self)));
        res.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static(mime::APPLICATION_OCTET_STREAM.as_ref()),
        );
        res
    }
}

impl IntoResponse for BytesMut {
    fn into_response(self) -> Response {
        self.freeze().into_response()
    }
}

impl IntoResponse for Cow<'static, [u8]> {
    fn into_response(self) -> Response {
        let mut res = Response::new(Body::new(http_body_util::Full::from(self)));
        res.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static(mime::APPLICATION_OCTET_STREAM.as_ref()),
        );
        res
    }
}

impl IntoResponse for Vec<u8> {
    fn into_response(self) -> Response {
        Cow::<'static, [u8]>::Owned(self).into_response()
    }
}

impl IntoResponse for &'static [u8] {
    fn into_response(self) -> Response {
        Cow::Borrowed(self).into_response()
    }
}

impl<const N: usize> IntoResponse for &'static [u8; N] {
    fn into_response(self) -> Response {
        self.as_slice().into_response()
    }
}

impl<const N: usize> IntoResponse for [u8; N] {
    fn into_response(self) -> Response {
        self.to_vec().into_response()
    }
}

impl IntoResponse for Box<[u8]> {
    fn into_response(self) -> Response {
        Vec::from(self).into_response()
    }
}

impl IntoResponse for HeaderMap {
    fn into_response(self) -> Response {
        let mut res = Response::new(Body::empty());
        *res.headers_mut() = self;
        res
    }
}

/// The error of a handler that can fail in several ways: anything that implements
/// [`IntoResponse`] converts into it with `?`, so one handler can mix monet's errors, a
/// `StatusCode` and the app's own errors.
#[derive(Debug)]
pub struct ErrorResponse(Response);

impl<E: IntoResponse> From<E> for ErrorResponse {
    fn from(err: E) -> Self {
        Self(err.into_response())
    }
}

/// `Result<T>` for handlers, with [`ErrorResponse`] as the default error.
pub type Result<T, E = ErrorResponse> = std::result::Result<T, E>;

impl<T: IntoResponse> IntoResponse for std::result::Result<T, ErrorResponse> {
    fn into_response(self) -> Response {
        match self {
            Ok(value) => value.into_response(),
            Err(ErrorResponse(resp)) => resp,
        }
    }
}

impl<T, E> IntoResponse for Result<T, E>
where
    T: IntoResponse,
    E: IntoResponse,
{
    fn into_response(self) -> Response {
        match self {
            Ok(value) => value.into_response(),
            Err(err) => err.into_response(),
        }
    }
}

impl<T> IntoResponse for Json<T>
where
    T: Serialize,
{
    fn into_response(self) -> Response {
        let mut buf = BytesMut::with_capacity(128).writer();
        let ser_result = serde_json::to_writer(&mut buf, &self.0);
        let buf = buf.into_inner();

        match ser_result {
            Ok(()) => {
                let json = HeaderValue::from_static(mime::APPLICATION_JSON.as_ref());
                ([(CONTENT_TYPE, json)], buf.freeze()).into_response()
            }
            Err(err) => reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to serialize the JSON response: {err}"),
            ),
        }
    }
}

impl<T> IntoResponse for Form<T>
where
    T: Serialize,
{
    fn into_response(self) -> Response {
        match serde_urlencoded::to_string(&self.0) {
            Ok(body) => {
                let form = HeaderValue::from_static(mime::APPLICATION_WWW_FORM_URLENCODED.as_ref());
                ([(CONTENT_TYPE, form)], body).into_response()
            }
            Err(err) => reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to serialize the form response: {err}"),
            ),
        }
    }
}

impl<T> IntoResponse for Html<T>
where
    T: IntoResponse,
{
    fn into_response(self) -> Response {
        let html = HeaderValue::from_static(mime::TEXT_HTML_UTF_8.as_ref());
        ([(CONTENT_TYPE, html)], self.0).into_response()
    }
}

impl IntoResponse for Redirect {
    /// A location that isn't a valid header value makes the response a `500`.
    fn into_response(self) -> Response {
        (self.status, [(LOCATION, self.location)]).into_response()
    }
}

#[cfg(test)]
mod tests {
    use http::{StatusCode, header};
    use serde::Serialize;

    use super::*;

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
            let body = crate::runtime::block_on(http_body_util::BodyExt::collect(resp.into_body()));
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
}
