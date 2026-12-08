use std::time::Duration;

use http::StatusCode;

use crate::{
    Middleware, Next, Request, ResponseFut, error::reject, fc::future::Race, runtime, state::States,
};

/// Answers a request that the routes it wraps don't answer within a time limit, with a
/// `503 Service Unavailable` by default. The handler, and the middlewares inside this one, are
/// dropped at that point, which cancels them at their current `.await`. The limit includes
/// reading the request body, because handlers read it themselves.
///
/// ```
/// use std::time::Duration;
///
/// use monet::{Request, Router, Timeout, get};
///
/// async fn report(_req: Request) -> &'static str {
///     "done"
/// }
///
/// let router = Router::new()
///     .at("/report", get(report))
///     .wrap(Timeout::new(Duration::from_secs(10)));
/// ```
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
    fn transform<'a>(
        &'a self,
        _states: &'a States,
        req: Request,
        next: Next<'a>,
    ) -> ResponseFut<'a> {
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
