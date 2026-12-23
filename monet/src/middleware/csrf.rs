use std::{
    collections::HashSet,
    fmt::{self, Formatter},
    rc::Rc,
};

use http::{Method, Uri};
use tracing::trace;

use crate::{IntoResponse, Middleware, Next, Request, Response};

#[derive(Clone, Default)]
struct Origins(HashSet<Vec<u8>>);

type ByPassFn = dyn Fn(&Method, &Uri) -> bool + 'static;

pub struct Csrf {
    allowed_origins: Origins,
    insecure_bypass: Option<Rc<ByPassFn>>,
}

impl Csrf {
    pub fn verify(&self, req: &Request) -> Result<(), CsrfError> {
        todo!()
    }
}

impl Middleware for Csrf {
    async fn transform(&self, req: Request, next: Next<'_>) -> Response {
        match self.verify(&req) {
            Ok(_) => next.run(req).await,
            Err(err) => {
                trace!(uri = %req.uri().path(), error = %err, "request rejected");
                ().into_response()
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
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.kind {
            CsrfErrorKind::CrossOriginRequest => f.write_str("Cross-Origin request detected"),
            CsrfErrorKind::CrossOriginRequestFromLegacyClient => {
                f.write_str("Cross-Origin request from legacy client detected")
            }
        }
    }
}
