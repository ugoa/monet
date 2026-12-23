use std::{collections::HashSet, fmt, rc::Rc};

use http::{Method, StatusCode, Uri};
use tracing::{debug, trace};

use crate::{IntoResponse, Middleware, Next, Request, Response};

#[derive(Clone, Default)]
struct Origins(HashSet<Vec<u8>>);

impl Origins {
    fn contains(&self, origin: &[u8]) -> bool {
        self.0.contains(origin)
    }

    fn insert(&mut self, origin: impl Into<Vec<u8>>) {
        self.0.insert(origin.into());
    }
}

type ByPassFn = dyn Fn(&Method, &Uri) -> bool + 'static;

pub struct Csrf<T = DefaultCsrfErrorResponse> {
    trusted_origins: Origins,
    insecure_bypass: Option<Rc<ByPassFn>>,
    rejection_response: T,
}

pub trait CsrfErrorResponse {
    /// Builds the response from the rejection error.
    fn build(&self, error: CsrfRejectionError) -> Response;
}

#[derive(Default)]
pub struct DefaultCsrfErrorResponse;

impl CsrfErrorResponse for DefaultCsrfErrorResponse {
    fn build(&self, _error: CsrfRejectionError) -> Response {
        StatusCode::FORBIDDEN.into_response()
    }
}

impl<T> Default for Csrf<T>
where
    T: Default,
{
    fn default() -> Self {
        Self {
            insecure_bypass: None,
            rejection_response: T::default(),
            trusted_origins: Origins::default(),
        }
    }
}

impl<T> Csrf<T>
where
    T: Default,
{
    pub fn new() -> Self {
        Csrf::default()
    }

    pub fn add_trusted_origin<S: AsRef<str>>(mut self, origin: S) -> Result<Self, CsrfConfigError> {
        let origin = origin.as_ref();

        use url::UriExt;
        Uri::parse_origin(origin)?;

        debug!(origin = %origin, "added trusted origin");

        self.trusted_origins.insert(origin.to_owned());

        Ok(self)
    }

    pub fn with_insecure_bypass<F>(mut self, predicate: F) -> Self
    where
        F: Fn(&Method, &Uri) -> bool + 'static,
    {
        debug!("added insecure bypass");

        self.insecure_bypass = Some(Rc::new(predicate));
        self
    }

    pub fn with_rejection_response<T2>(self, rejection_response: T2) -> Csrf<T2> {
        Csrf {
            insecure_bypass: self.insecure_bypass,
            trusted_origins: self.trusted_origins,
            rejection_response,
        }
    }

    fn verify(&self, req: &Request) -> Result<(), CsrfRejectionError> {
        if matches!(
            req.method(),
            &Method::GET | &Method::HEAD | &Method::OPTIONS
        ) {
            trace!(uri = %req.uri().path(), "request passed: safe method");
            return Ok(());
        }

        let origin_opt: Option<&[u8]> = req.headers().get("origin").map(|h| h.as_bytes());

        let origin_uri_opt: Option<Uri> = origin_opt
            .filter(|b| !b.is_empty())
            .and_then(|b| Uri::try_from(b).ok())
            .filter(|u| matches!(u.scheme_str(), Some("http" | "https")));

        let sec_fetch_site_opt: Option<&[u8]> =
            req.headers().get("sec-fetch-site").map(|h| h.as_bytes());

        let is_exempt = || -> bool {
            let bypass: bool = self
                .insecure_bypass
                .as_ref()
                .is_some_and(|bypass| bypass(req.method(), req.uri()));

            if bypass {
                trace!(uri = %req.uri().path(), "request passed: bypassed");
                return true;
            }

            let trusted = origin_opt.is_some_and(|b| self.trusted_origins.contains(b));

            if trusted {
                trace!(uri = %req.uri().path(), "request passed: trusted origin");
                return true;
            }
            false
        };

        match sec_fetch_site_opt {
            Some(b"same-origin" | b"none") => {
                trace!(uri = %req.uri().path(), "request passed: sec-fetch-site is same-origin or none");
                return Ok(());
            }
            None | Some(b"") => {} // fall through to Origin check
            Some(_) if is_exempt() => return Ok(()),
            Some(_) => {
                return Err(CsrfRejectionError {
                    kind: CsrfRejectionErrorKind::CrossOriginRequest,
                });
            }
        }

        if matches!(origin_opt, None | Some(b"")) {
            trace!(uri = %req.uri().path(), "request passed: neither sec-fetch-site nor origin header (same-origin or not a browser request)");
            return Ok(());
        }

        let host_opt = req.headers().get("host").map(|h| h.as_bytes());

        let effective_host_opt = req
            .uri()
            .authority()
            .map(|a| a.as_str().as_bytes())
            .or(host_opt);

        if let (Some(uri), Some(effective_host)) = (&origin_uri_opt, &effective_host_opt)
            && uri.authority().map(|a| a.as_str().as_bytes()) == Some(effective_host)
        {
            trace!(uri = %req.uri().path(), "request passed: origin is same as host");
            return Ok(());
        }

        if is_exempt() {
            return Ok(());
        }

        Err(CsrfRejectionError {
            kind: CsrfRejectionErrorKind::CrossOriginRequestFromLegacyClient,
        })
    }
}

/// Errors that can occur while configuring [`Csrf`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CsrfConfigError {
    /// The origin string could not be parsed as a URI.
    InvalidOriginUrl {
        /// The offending origin string.
        origin: String,
        /// The parser error message.
        message: String,
    },

    /// An origin URL containing a path, query, or fragment was added as a
    /// trusted origin.
    InvalidOriginUrlComponents {
        /// The offending origin string.
        origin: String,
    },

    /// An origin with a scheme other than `http` or `https` (e.g. `file://`,
    /// `mailto:`, or a bare host with no scheme) was added as a trusted
    /// origin. Such origins can never match a browser-supplied request
    /// `Origin`.
    OpaqueOrigin {
        /// The offending origin string.
        origin: String,
    },

    /// A trusted origin contained non-ASCII characters. Browsers send IDN
    /// hostnames in punycode form, so the configured value must use the
    /// punycode form (e.g. `xn--exmple-cua.com`) to ever match.
    NonAsciiHostname {
        /// The offending origin string.
        origin: String,
    },
}

impl fmt::Display for CsrfConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CsrfConfigError::InvalidOriginUrl { origin, message } => {
                write!(f, "invalid origin {origin:?}: {message}")
            }
            CsrfConfigError::InvalidOriginUrlComponents { origin } => write!(
                f,
                "invalid origin {origin:?}: path, query, and fragment are not allowed"
            ),
            CsrfConfigError::OpaqueOrigin { origin } => {
                write!(f, "invalid origin {origin:?}: scheme must be http or https")
            }
            CsrfConfigError::NonAsciiHostname { origin } => write!(
                f,
                "invalid origin {origin:?}: non-ASCII hostnames must be supplied in punycode (xn--…)"
            ),
        }
    }
}

impl Middleware for Csrf {
    async fn transform(&self, req: Request, next: Next<'_>) -> Response {
        match self.verify(&req) {
            Ok(_) => next.run(req).await,
            Err(err) => {
                trace!(uri = %req.uri().path(), error = %err, "request rejected");

                let mut response = self.rejection_response.build(err.clone());
                response.extensions_mut().insert(err);
                response
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct CsrfRejectionError {
    pub kind: CsrfRejectionErrorKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CsrfRejectionErrorKind {
    /// A cross-origin request was detected via `Sec-Fetch-Site`.
    CrossOriginRequest,

    /// A request without `Sec-Fetch-Site` failed the `Origin`/`Host` fallback
    /// check. Modern browsers always send `Sec-Fetch-Site`, so this typically
    /// means the request came from an old browser or non-browser client.
    CrossOriginRequestFromLegacyClient,
}

impl fmt::Display for CsrfRejectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            CsrfRejectionErrorKind::CrossOriginRequest => {
                f.write_str("Cross-Origin request detected")
            }
            CsrfRejectionErrorKind::CrossOriginRequestFromLegacyClient => {
                f.write_str("Cross-Origin request from legacy client detected")
            }
        }
    }
}

mod url {

    use http::Uri;

    use super::CsrfConfigError;

    /// Internal extension methods on [`http::Uri`] used by the CSRF middleware to
    /// validate trusted-origin strings.
    pub(crate) trait UriExt: Sized {
        /// Parses a trusted-origin string of the form `scheme://host[:port]`.
        ///
        /// Rejects inputs that can't represent a browser `Origin`:
        ///
        /// - unparseable URIs ([`ConfigError::InvalidOriginUrl`]);
        /// - non-`http`/`https` schemes or missing host ([`ConfigError::OpaqueOrigin`]);
        /// - any path, query, or fragment component
        ///   ([`ConfigError::InvalidOriginUrlComponents`] — including a bare trailing
        ///   `/` and fragments that `http::Uri` would otherwise silently strip);
        /// - non-ASCII hostnames ([`ConfigError::NonAsciiHostname`] — IDN hosts
        ///   must be supplied in punycode, since that's what browsers send).
        ///
        /// The returned [`Uri`] is parsed but not normalized; the origin is matched
        /// against the request's `Origin` header byte-for-byte.
        fn parse_origin(input: &str) -> Result<Self, CsrfConfigError>;
    }

    impl UriExt for Uri {
        fn parse_origin(input: &str) -> Result<Self, CsrfConfigError> {
            if input.contains('#') {
                return Err(CsrfConfigError::InvalidOriginUrlComponents {
                    origin: input.to_owned(),
                });
            }

            // browsers will send punycode anyways
            if !input.is_ascii() {
                return Err(CsrfConfigError::NonAsciiHostname {
                    origin: input.to_owned(),
                });
            }

            let uri: Uri = input.parse().map_err(|e: http::uri::InvalidUri| {
                CsrfConfigError::InvalidOriginUrl {
                    origin: input.to_owned(),
                    message: e.to_string(),
                }
            })?;

            if !matches!(uri.scheme_str(), Some("http" | "https"))
                || uri.host().map_or(true, |h| h.is_empty())
            {
                return Err(CsrfConfigError::OpaqueOrigin {
                    origin: input.to_owned(),
                });
            }

            // Reject any path/query (fragments are rejected above). `http::Uri`
            // reports `path()` as "/" for both `scheme://host` and `scheme://host/`,
            // so detect a path from the raw input (everything after "://") to reach
            // parity with Go, which rejects a non-empty path — including a bare "/".
            let after_scheme = input.split_once("://").map_or("", |(_, rest)| rest);

            if after_scheme.contains('/') || uri.query().is_some() {
                return Err(CsrfConfigError::InvalidOriginUrlComponents {
                    origin: input.to_owned(),
                });
            }

            Ok(uri)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn test_parse_origin_accepts() {
            for input in [
                "https://example.com",
                "http://example.com",
                "https://example.com:8443",
                "HTTPS://Example.COM",
            ] {
                assert!(
                    Uri::parse_origin(input).is_ok(),
                    "expected Ok for {input:?}, got {:?}",
                    Uri::parse_origin(input)
                );
            }
        }

        #[test]
        fn test_parse_origin_rejects() {
            // Each row maps an input to the expected ConfigError variant.
            // Marker functions over closures because PartialEq on the enum already
            // makes equality the easy assertion shape.
            type Check = fn(&CsrfConfigError) -> bool;
            let cases: &[(&str, Check)] = &[
                // http::Uri rejects these outright at parse time.
                ("not a valid url", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrl { .. })
                }),
                ("https://", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrl { .. })
                }),
                ("file:///", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrl { .. })
                }),
                // Parse OK but scheme is not http/https (or absent).
                ("example.com", |e| {
                    matches!(e, CsrfConfigError::OpaqueOrigin { .. })
                }),
                ("file://host/path", |e| {
                    matches!(e, CsrfConfigError::OpaqueOrigin { .. })
                }),
                ("mailto:x@y.z", |e| {
                    matches!(e, CsrfConfigError::OpaqueOrigin { .. })
                }),
                ("javascript:alert(1)", |e| {
                    matches!(e, CsrfConfigError::OpaqueOrigin { .. })
                }),
                // Path/query/fragment not allowed on a trusted origin. A bare
                // trailing slash is a (non-empty) path too — rejected, matching Go.
                ("https://example.com/", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrlComponents { .. })
                }),
                ("https://example.com/path", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrlComponents { .. })
                }),
                ("https://example.com/path?query=value", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrlComponents { .. })
                }),
                ("https://example.com/path#fragment", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrlComponents { .. })
                }),
                // http::Uri silently strips fragments; the `contains('#')` pre-check
                // surfaces these as component errors instead of letting them slip in.
                ("https://example.com#fragment", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrlComponents { .. })
                }),
                ("https://example.com/#fragment", |e| {
                    matches!(e, CsrfConfigError::InvalidOriginUrlComponents { .. })
                }),
                // IDN hosts must be supplied in punycode.
                ("https://ümlaut.de", |e| {
                    matches!(e, CsrfConfigError::NonAsciiHostname { .. })
                }),
                ("https://日本.jp", |e| {
                    matches!(e, CsrfConfigError::NonAsciiHostname { .. })
                }),
            ];

            for (input, predicate) in cases {
                match Uri::parse_origin(input) {
                    Err(e) if predicate(&e) => {}
                    other => panic!("unexpected result for {:?}: {:?}", input, other),
                }
            }
        }
    }
}
