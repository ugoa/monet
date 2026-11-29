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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use http::{HeaderMap, Method, StatusCode, Version};

    use super::Timeout;
    use crate::{
        Request, Router, States,
        body::Body,
        get,
        request::{Extensions, Parts},
        runtime,
    };

    async fn slow(_req: Request) -> &'static str {
        runtime::sleep(Duration::from_secs(5)).await;
        "slow"
    }

    async fn fast(_req: Request) -> &'static str {
        "fast"
    }

    fn status(router: &Router, uri: &str) -> StatusCode {
        let req = Request::from_parts(
            Parts {
                method: Method::GET,
                uri: uri.parse().unwrap(),
                version: Version::HTTP_11,
                headers: HeaderMap::new(),
                extensions: Extensions::default(),
                hyper_extensions: Default::default(),
                peer_addr: None,
                tls: false,
            },
            Body::empty(),
        );
        runtime::block_on(router.dispatch(&States::new(), req)).status()
    }

    #[test]
    fn a_request_that_runs_out_of_time_gets_the_timeouts_status() {
        let limit = Duration::from_millis(50);
        let router = Router::new()
            .at("/slow", get(slow))
            .at("/fast", get(fast))
            .wrap(Timeout::new(limit));
        assert_eq!(status(&router, "/fast"), StatusCode::OK);
        assert_eq!(status(&router, "/slow"), StatusCode::SERVICE_UNAVAILABLE);

        let router = Router::new()
            .at("/slow", get(slow))
            .wrap(Timeout::new(limit).status(StatusCode::GATEWAY_TIMEOUT));
        assert_eq!(status(&router, "/slow"), StatusCode::GATEWAY_TIMEOUT);
    }
}
