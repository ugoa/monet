#![doc = include_str!("docs/response.md")]

use std::{borrow::Cow, fmt::Display, pin::Pin};

use bytes::{BufMut, Bytes, BytesMut};
use http::{
    HeaderMap, HeaderName, HeaderValue, Response as HttpResponse, StatusCode,
    header::{CONTENT_TYPE, LOCATION},
};
use serde::Serialize;

use crate::{
    Form, Html, Json,
    body::Body,
    error::{BoxError, reject},
};

pub type Response<T = Body> = HttpResponse<T>;

pub(crate) type ResponseFut<'a> = Pin<Box<dyn Future<Output = Response> + 'a>>;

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

pub trait IntoHeaders {
    fn into_headers(self) -> Result<HeaderMap, String>;
}

impl IntoHeaders for HeaderMap {
    fn into_headers(self) -> Result<HeaderMap, String> {
        Ok(self)
    }
}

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

#[derive(Debug)]
pub struct ErrorResponse(Response);

impl<E: IntoResponse> From<E> for ErrorResponse {
    fn from(err: E) -> Self {
        Self(err.into_response())
    }
}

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
        match serde_html_form::to_string(&self.0) {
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

/// A response that sends the client to another URI, in its `Location` header.
#[derive(Debug, Clone)]
#[must_use]
pub struct Redirect {
    pub(crate) status: http::StatusCode,
    pub(crate) location: String,
}

impl Redirect {
    /// `303 See Other`: the client fetches `uri` with `GET`. It's the usual answer to a posted
    /// form, so reloading the page doesn't post the form again.
    pub fn to(uri: impl Into<String>) -> Self {
        Self::new(http::StatusCode::SEE_OTHER, uri)
    }

    /// `307 Temporary Redirect`: the client repeats the request at `uri`, with the same method
    /// and body.
    pub fn temporary(uri: impl Into<String>) -> Self {
        Self::new(http::StatusCode::TEMPORARY_REDIRECT, uri)
    }

    /// `308 Permanent Redirect`: like [`Redirect::temporary`], but clients may remember it.
    pub fn permanent(uri: impl Into<String>) -> Self {
        Self::new(http::StatusCode::PERMANENT_REDIRECT, uri)
    }

    fn new(status: http::StatusCode, uri: impl Into<String>) -> Self {
        Self {
            status,
            location: uri.into(),
        }
    }
}

impl IntoResponse for Redirect {
    fn into_response(self) -> Response {
        (self.status, [(LOCATION, self.location)]).into_response()
    }
}
