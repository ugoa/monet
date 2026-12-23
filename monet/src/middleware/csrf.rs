use std::{cell::RefCell, collections::HashSet, fmt, rc::Rc};

use http::{Method, StatusCode, Uri};
use tracing::trace;

use crate::{IntoResponse, Middleware, Next, Request, Response};

#[derive(Clone, Default)]
struct Origins(HashSet<Vec<u8>>);

type ByPassFn = dyn Fn(&Method, &Uri) -> bool + 'static;

pub struct Csrf<T = DefaultCsrfErrorResponse> {
    allowed_origins: Origins,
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
            allowed_origins: Origins::default(),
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
        todo!()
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
