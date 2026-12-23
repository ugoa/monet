use std::{cell::RefCell, collections::HashSet, fmt, rc::Rc};

use http::{Method, StatusCode, Uri};
use tracing::trace;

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
    custom_rejection_response: T,
}

pub trait CsrfErrorResponse {
    /// Builds the response from the rejection error.
    fn build(&self, error: CsrfError) -> Response;
}

#[derive(Default)]
struct DefaultCsrfErrorResponse;

impl CsrfErrorResponse for DefaultCsrfErrorResponse {
    fn build(&self, _error: CsrfError) -> Response {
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
            custom_rejection_response: T::default(),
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

    fn verify(&self, req: &Request) -> Result<(), CsrfError> {
        if matches!(
            req.method(),
            &Method::GET | &Method::HEAD | &Method::OPTIONS
        ) {
            trace!(uri = %req.uri().path(), "request passed: safe method");
            return Ok(());
        }

        let origin: Option<&[u8]> = req.headers().get("origin").map(|h| h.as_bytes());

        let origin_uri: Option<Uri> = origin
            .filter(|b| !b.is_empty())
            .and_then(|b| Uri::try_from(b).ok())
            .filter(|u| matches!(u.scheme_str(), Some("http" | "https")));

        let sec_fetch_site: Option<&[u8]> =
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

            let trusted = origin.is_some_and(|b| self.trusted_origins.contains(b));

            if trusted {
                trace!(uri = %req.uri().path(), "request passed: trusted origin");
                return true;
            }
            false
        };

        match sec_fetch_site {
            Some(b"same-origin" | b"none") => {
                trace!(uri = %req.uri().path(), "request passed: sec-fetch-site is same-origin or none");
                return Ok(());
            }
            None | Some(b"") => {} // fall through to Origin check
            Some(_) if is_exempt() => return Ok(()),
            Some(_) => {
                return Err(CsrfError {
                    kind: CsrfErrorKind::CrossOriginRequest,
                });
            }
        }

        let host_opt = req.headers().get("host").map(|h| h.as_bytes());

        let effective_host_opt = req
            .uri()
            .authority()
            .map(|a| a.as_str().as_bytes())
            .or(host_opt);

        if let (Some(uri), Some(effective_host)) = (&origin_uri, &effective_host_opt)
            && uri.authority().map(|a| a.as_str().as_bytes()) == Some(effective_host)
        {
            trace!(uri = %req.uri().path(), "request passed: origin is same as host");
            Ok(())
        } else {
            Err(CsrfError {
                kind: CsrfErrorKind::CrossOriginRequestFromLegacyClient,
            })
        }
    }
}

impl Middleware for Csrf {
    async fn transform(&self, req: Request, next: Next<'_>) -> Response {
        match self.verify(&req) {
            Ok(_) => next.run(req).await,
            Err(err) => {
                trace!(uri = %req.uri().path(), error = %err, "request rejected");

                let mut response = self.custom_rejection_response.build(err.clone());
                response.extensions_mut().insert(err);
                response
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct CsrfError {
    kind: CsrfErrorKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CsrfErrorKind {
    /// A cross-origin request was detected via `Sec-Fetch-Site`.
    CrossOriginRequest,

    /// A request without `Sec-Fetch-Site` failed the `Origin`/`Host` fallback
    /// check. Modern browsers always send `Sec-Fetch-Site`, so this typically
    /// means the request came from an old browser or non-browser client.
    CrossOriginRequestFromLegacyClient,
}

impl fmt::Display for CsrfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            CsrfErrorKind::CrossOriginRequest => f.write_str("Cross-Origin request detected"),
            CsrfErrorKind::CrossOriginRequestFromLegacyClient => {
                f.write_str("Cross-Origin request from legacy client detected")
            }
        }
    }
}
