use std::panic::AssertUnwindSafe;

use futures_util::FutureExt;
use http::StatusCode;

use crate::{IntoResponse, Middleware, Next, Request, ResponseFuture, state::States};

#[derive(Default, Debug, Clone)]
pub struct CatchPanic;

impl Middleware for CatchPanic {
    fn transform<'a>(
        &'a self,
        _states: &'a States,
        req: Request,
        next: Next<'a>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            AssertUnwindSafe(next.run(req))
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
