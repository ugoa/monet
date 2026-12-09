use cookie::{Cookie, CookieBuilder};
use http::{HeaderMap, HeaderValue, header};

use crate::{
    Request,
    response::{IntoHeaders, IntoResponse, Response, with_headers},
};

impl Request {
    pub fn cookies(&self) -> impl Iterator<Item = Cookie<'_>> {
        self.headers()
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(Cookie::split_parse)
            .filter_map(Result::ok)
    }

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

impl<const N: usize> IntoHeaders for [Cookie<'_>; N] {
    fn into_headers(self) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::with_capacity(N);
        for cookie in &self {
            set_cookie(&mut headers, cookie)?;
        }
        Ok(headers)
    }
}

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
