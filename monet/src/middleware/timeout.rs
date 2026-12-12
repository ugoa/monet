use std::time::Duration;

use http::StatusCode;

use crate::{Middleware, Next, Request, ResponseFut, error::reject, fc::future::Race, runtime};

/// Answers requests that take too long. See [Timeout](crate::middleware#timeout) for more details.
#[derive(Clone, Copy, Debug)]
pub struct Timeout {
    limit: Duration,
    status: StatusCode,
}

impl Timeout {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            status: StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    /// The status of the response to a request that ran out of time.
    pub fn status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }
}

impl Middleware for Timeout {
    fn transform<'a>(&'a self, req: Request, next: Next<'a>) -> ResponseFut<'a> {
        Box::pin(async move {
            let answer = async { Some(next.run(req).await) };
            let expire = async {
                runtime::sleep(self.limit).await;
                None
            };
            match (answer, expire).race().await {
                Some(resp) => resp,
                None => reject(
                    self.status,
                    format!("The request wasn't answered within {:?}", self.limit),
                ),
            }
        })
    }
}
