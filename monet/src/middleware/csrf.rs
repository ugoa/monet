use http::{Method, StatusCode, Uri, header, uri::Authority};

use crate::{Middleware, Next, Request, Response, error::reject};

/// Refuses requests that pages on other sites send in the name of a logged-in user. See
/// [CSRF](crate::middleware#csrf) for more details.
#[derive(Clone, Debug, Default)]
pub struct Csrf {
    origins: Vec<String>,
}

impl Csrf {
    pub fn new() -> Self {
        Self::default()
    }

    /// Other origins who may send requests, such as `"https://app.example.com"`, compared
    /// case-insensitively.
    ///
    /// # Panics
    ///
    /// Panics if an origin isn't `http` or `https`, followed by a host and an optional port.
    pub fn allow_origins<I>(mut self, origins: I) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let origins = origins.into_iter().map(|origin| {
            let origin = origin.as_ref();
            if let Err(reason) = check_origin(origin) {
                panic!("`{origin}` isn't a valid origin: {reason}");
            }
            origin.to_owned()
        });
        self.origins = origins.collect();
        self
    }

    fn verify(&self, req: &Request) -> Result<(), &'static str> {
        if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
            return Ok(());
        }
        let headers = req.headers();
        let origin = headers
            .get(header::ORIGIN)
            .map(|v| v.as_bytes())
            .filter(|v| !v.is_empty());
        let trusted = || {
            origin.is_some_and(|origin| {
                self.origins
                    .iter()
                    .any(|allowed| allowed.as_bytes().eq_ignore_ascii_case(origin))
            })
        };

        match headers.get("sec-fetch-site").map(|v| v.as_bytes()) {
            Some(b"same-origin" | b"none") => return Ok(()),
            None | Some(b"") => {}
            Some(_) if trusted() => return Ok(()),
            Some(_) => {
                return Err("The browser says that a page on another site sent this request");
            }
        }

        // Browsers that don't send `Sec-Fetch-Site` still send `Origin` on such requests, so a
        // request with neither comes from outside a browser, and carries no cookies by itself.
        let Some(origin) = origin else {
            return Ok(());
        };
        let host = req
            .uri()
            .authority()
            .map(|a| a.as_str().as_bytes())
            .or_else(|| headers.get(header::HOST).map(|v| v.as_bytes()));
        let same = host.is_some_and(|host| {
            Uri::try_from(origin).is_ok_and(|uri| {
                matches!(uri.scheme_str(), Some("http" | "https"))
                    && uri
                        .authority()
                        .is_some_and(|a| a.as_str().as_bytes().eq_ignore_ascii_case(host))
            })
        });
        if same || trusted() {
            Ok(())
        } else {
            Err("The request's Origin doesn't match its Host")
        }
    }
}

impl Middleware for Csrf {
    async fn transform(&self, req: Request, next: Next<'_>) -> Response {
        match self.verify(&req) {
            Ok(()) => next.run(req).await,
            Err(reason) => reject(StatusCode::FORBIDDEN, reason.to_owned()),
        }
    }
}

fn check_origin(origin: &str) -> Result<(), &'static str> {
    if !origin.is_ascii() {
        return Err("write the host in punycode (`xn--...`), as browsers send it");
    }
    let Some((scheme, authority)) = origin.split_once("://") else {
        return Err("it needs a scheme, such as `https://`");
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err("the scheme must be http or https");
    }
    if authority.contains(['/', '?', '#', '@']) {
        return Err("it may have only a host and a port, not even a trailing `/`");
    }
    if authority.is_empty() || authority.parse::<Authority>().is_err() {
        return Err("the host isn't valid");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check_origin;

    #[test]
    fn only_what_a_browser_sends_is_a_valid_origin() {
        for origin in [
            "https://example.com",
            "http://example.com",
            "https://example.com:8443",
            "HTTPS://Example.COM",
            "http://[::1]:8080",
        ] {
            assert_eq!(check_origin(origin), Ok(()), "{origin}");
        }
        for origin in [
            "",
            "example.com",
            "not a valid url",
            "https://",
            "file:///",
            "file://host",
            "mailto:x@y.z",
            "javascript:alert(1)",
            "https://example.com/",
            "https://example.com/path",
            "https://example.com?query=value",
            "https://example.com#fragment",
            "https://user@example.com",
            "https://exa mple.com",
            "https://ümlaut.de",
        ] {
            assert!(check_origin(origin).is_err(), "{origin}");
        }
    }
}
