//! Reading the request's cookies, and setting cookies on the response through the header tuples
//! of [`IntoResponse`](crate::IntoResponse).

use cookie::{Cookie, CookieBuilder};
use http::{HeaderMap, HeaderValue, header};

use crate::{
    Request,
    response::{IntoHeaders, IntoResponse, Response, with_headers},
};

impl Request {
    /// The cookies that the client sent, in its `Cookie` headers. A cookie that can't be parsed is
    /// skipped.
    pub fn cookies(&self) -> impl Iterator<Item = Cookie<'_>> {
        self.headers()
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(Cookie::split_parse)
            .filter_map(Result::ok)
    }

    /// The cookie named `name`, or the first one if the client sent several with that name.
    pub fn cookie(&self, name: &str) -> Option<Cookie<'_>> {
        self.cookies().find(|cookie| cookie.name() == name)
    }
}

fn set_cookie(headers: &mut HeaderMap, cookie: &Cookie<'_>) -> Result<(), String> {
    let value = HeaderValue::try_from(cookie.to_string())
        .map_err(|e| format!("invalid value for the cookie `{}`: {e}", cookie.name()))?;
    headers.append(header::SET_COOKIE, value);
    Ok(())
}

/// A cookie for the client to store, as a `Set-Cookie` header: `(cookie, body)`. To delete a
/// cookie, send one with the same name and path, made with
/// [`CookieBuilder::removal`].
impl IntoHeaders for Cookie<'_> {
    fn into_headers(self) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::new();
        set_cookie(&mut headers, &self)?;
        Ok(headers)
    }
}

impl IntoHeaders for CookieBuilder<'_> {
    fn into_headers(self) -> Result<HeaderMap, String> {
        self.build().into_headers()
    }
}

/// Several cookies, each as its own `Set-Cookie` header.
impl<const N: usize> IntoHeaders for [Cookie<'_>; N] {
    fn into_headers(self) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::with_capacity(N);
        for cookie in &self {
            set_cookie(&mut headers, cookie)?;
        }
        Ok(headers)
    }
}

/// Cookies alone are a response with an empty body, so a status can go in front of them:
/// `(StatusCode::NO_CONTENT, cookie)`.
impl IntoResponse for Cookie<'_> {
    fn into_response(self) -> Response {
        with_headers(().into_response(), self)
    }
}

impl IntoResponse for CookieBuilder<'_> {
    fn into_response(self) -> Response {
        with_headers(().into_response(), self)
    }
}

impl<const N: usize> IntoResponse for [Cookie<'_>; N] {
    fn into_response(self) -> Response {
        with_headers(().into_response(), self)
    }
}

#[cfg(test)]
mod tests {
    use cookie::{Cookie, SameSite, time::Duration};
    use http::{HeaderMap, StatusCode, header};

    use crate::{
        IntoResponse, Request,
        body::Body,
        request::{Extensions, Parts},
    };

    fn request(cookies: &[&str]) -> Request {
        let mut headers = HeaderMap::new();
        for value in cookies {
            headers.append(header::COOKIE, value.parse().unwrap());
        }
        Request::from_parts(
            Parts {
                method: http::Method::GET,
                uri: "/".parse().unwrap(),
                version: http::Version::HTTP_11,
                headers,
                extensions: Extensions::default(),
                hyper_extensions: Default::default(),
                peer_addr: None,
                tls: false,
            },
            Body::empty(),
        )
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
}
