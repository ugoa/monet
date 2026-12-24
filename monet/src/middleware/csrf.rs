use crate::{Middleware, Next, Request, Response, error::reject};
use http::{Method, StatusCode, Uri, header, uri::Authority};
use tracing::trace;

/// Refuses requests that pages on other sites send in the name of a logged-in user. See
/// [CSRF](crate::middleware#csrf) for more details.
#[derive(Clone, Debug, Default)]
pub struct Csrf {
    origins: Vec<String>,
}

impl Csrf {
    /// Creates a new `Csrf` Middleware with no trusted origins.
    pub fn new() -> Self {
        Self::default()
    }

    /// Other origins whose page may send requests, such as `"https://app.example.com"`, compared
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

        let origin_opt = req
            .headers()
            .get(header::ORIGIN)
            .map(|v| v.as_bytes())
            .filter(|v| !v.is_empty());

        if origin_opt.is_some_and(|orig| {
            self.origins
                .iter()
                .any(|allowed| allowed.as_bytes().eq_ignore_ascii_case(orig))
        }) {
            trace!("request passed: allowed origin");
            return Ok(());
        }

        // Ref: https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Sec-Fetch-Site#syntax
        if let Some(value) = req.headers().get("sec-fetch-site").map(|v| v.as_bytes())
            && !value.is_empty()
        {
            return if value == b"same-origin" || value == b"none" {
                trace!("request passed: sec-fetch-site is same-origin or none");
                Ok(())
            } else {
                Err("Cross-Origin request detected")
            };
        }

        // sec-fetch-site is non-exist at this point
        let Some(origin) = origin_opt else {
            trace!(
                "request passed: neither sec-fetch-site nor origin header (same-origin or not a browser request)"
            );
            return Ok(());
        };

        // "http://example.org:80/hello/world" -> "example.org:80"
        let host = req
            .uri()
            .authority()
            .map(|a| a.as_str().as_bytes())
            .or_else(|| req.headers().get(header::HOST).map(|v| v.as_bytes()));

        let same_host = host.is_some_and(|host| {
            Uri::try_from(origin).is_ok_and(|uri| {
                matches!(uri.scheme_str(), Some("http" | "https"))
                    && uri
                        .authority()
                        .is_some_and(|a| a.as_str().as_bytes().eq_ignore_ascii_case(host))
            })
        });

        if same_host {
            trace!("request passed: origin is same as host");
            Ok(())
        } else {
            Err("Cross-Origin request from legacy client detected")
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
