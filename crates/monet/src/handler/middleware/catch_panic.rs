use std::panic::AssertUnwindSafe;

use futures_util::FutureExt;
use http::StatusCode;

use crate::{Chain, IntoResponse, Middleware, Request, handler::ResponseFuture};

#[derive(Default, Debug, Clone)]
pub struct CatchPanic;

impl<S: 'static> Middleware<S> for CatchPanic {
    fn transform<'a>(
        &'a self,
        _state: &'a S,
        req: Request,
        chain: Chain<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            AssertUnwindSafe(chain.next(req))
                .catch_unwind()
                .await
                .unwrap_or_else(|err| {
                    tracing::error!(error = ?err, "panic occurred");

                    let mut resp = "Service panicked".into_response();
                    *resp.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                    resp
                })
        })
    }
}
