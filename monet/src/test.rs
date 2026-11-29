//! Testing an app without starting a server.
//!
//! A [`TestClient`] sends requests straight to a router, with the states that a worker would give
//! it, so a test needs no port and no client. It runs on the test's own thread, on whichever
//! runtime the test starts, such as [`block_on`](crate::block_on).
//!
//! ```
//! use monet::{Request, Router, States, get, test::TestClient};
//!
//! struct Greeting(&'static str);
//!
//! let router = Router::new().at("/", get(async |_: Request, greeting: &Greeting| greeting.0));
//! let client = TestClient::new((router, States::new().add(Greeting("hello"))));
//! monet::block_on(async {
//!     let response = client.get("/").await;
//!     assert_eq!(response.status(), 200);
//!     assert_eq!(monet::test::text(response).await, "hello");
//! });
//! ```

use std::{future::poll_fn, rc::Rc, task::Poll};

use futures_concurrency::future::FutureGroup;
use http_body_util::BodyExt;

use crate::{
    IntoApp, Request, Response, Router, ShutdownHandle, States, Worker,
    body::Body,
    router::report_missing,
    shutdown::Control,
    worker::{JobFut, Queue},
};

/// Sends requests to an app's router, as a worker of a running server would.
///
/// Its states are the app's, with the [`Worker`] and [`ShutdownHandle`] that a worker adds, so a
/// handler that spawns a background job works as it does in a server. The jobs wait until
/// [`run_jobs`](Self::run_jobs) runs them.
pub struct TestClient {
    router: Router,
    states: States,
    queue: Rc<Queue>,
}

impl TestClient {
    /// Takes the app as a server's initializer returns it: a router, or a router and its states.
    ///
    /// # Panics
    ///
    /// Panics if a route needs a state that the app doesn't provide, as a server does at start.
    pub fn new(app: impl IntoApp) -> Self {
        let (router, mut states) = app.into_app();
        if !states.contains::<ShutdownHandle>() {
            states = states.add(ShutdownHandle(Control::new()));
        }
        let (worker, queue) = Worker::new();
        let states = states.add(worker);
        let problems = router.missing(&states);
        if !problems.is_empty() {
            panic!("{}", report_missing(problems, &states));
        }
        queue.set_states(&states);
        Self {
            router,
            states,
            queue,
        }
    }

    /// Sends a request, such as one that `http::Request::builder()` builds, and returns the
    /// response. The request has no peer address and didn't come over TLS.
    pub async fn send(&self, req: impl Into<Request>) -> Response {
        self.router.dispatch(&self.states, req.into()).await
    }

    /// Sends `GET uri`, with no headers and an empty body.
    ///
    /// # Panics
    ///
    /// Panics if `uri` isn't a valid URI.
    pub async fn get(&self, uri: &str) -> Response {
        let req = http::Request::get(uri)
            .body(Body::empty())
            .expect("a GET request with a valid URI");
        self.send(req).await
    }

    /// Runs the background jobs that handlers have spawned, and the jobs that those jobs spawn,
    /// until none is left.
    pub async fn run_jobs(&self) {
        let mut jobs = FutureGroup::<JobFut<'_>>::new();
        poll_fn(|cx| {
            // Each poll starts the jobs that were queued, so the last one leaves the queue empty.
            while self.queue.poll(cx, &self.states, &mut jobs).is_ready() {}
            if jobs.is_empty() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    /// The states that handlers get, to check what a request changed.
    pub fn states(&self) -> &States {
        &self.states
    }
}

/// Reads the whole body of `response` as bytes.
///
/// # Panics
///
/// Panics if the body fails, as one that streams an error does.
pub async fn bytes(response: Response) -> bytes::Bytes {
    match response.into_body().collect().await {
        Ok(body) => body.to_bytes(),
        Err(e) => panic!("the response body failed: {e}"),
    }
}

/// Reads the whole body of `response` as text.
///
/// # Panics
///
/// Panics if the body fails or isn't UTF-8.
pub async fn text(response: Response) -> String {
    String::from_utf8(bytes(response).await.to_vec()).expect("a response body in UTF-8")
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use http::StatusCode;

    use super::*;
    use crate::{get, post};

    struct Hits(Cell<u32>);

    fn app() -> (Router, States) {
        let router = Router::new()
            .at(
                "/hits",
                get(async |_: Request, hits: &Hits| hits.0.get().to_string()),
            )
            .at(
                "/later",
                post(async |_: Request, worker: &Worker| {
                    // A job that spawns another one, which `run_jobs` waits for too.
                    worker.spawn(async |hits: &Hits, worker: &Worker| {
                        hits.0.set(hits.0.get() + 1);
                        // It waits once, so `run_jobs` has to wait for it.
                        worker.spawn(async |hits: &Hits| {
                            futures_lite::future::yield_now().await;
                            hits.0.set(hits.0.get() + 10);
                        });
                    });
                    StatusCode::ACCEPTED
                }),
            )
            .at(
                "/echo",
                post(async |req: Request| req.into_bytes().await.unwrap()),
            );
        (router, States::new().add(Hits(Cell::new(0))))
    }

    #[test]
    fn a_request_reaches_its_route_with_the_apps_states() {
        crate::runtime::block_on(async {
            let client = TestClient::new(app());
            assert_eq!(text(client.get("/hits").await).await, "0");
            assert_eq!(client.get("/nowhere").await.status(), StatusCode::NOT_FOUND);
        });
    }

    #[test]
    fn a_request_built_with_http_carries_its_body() {
        crate::runtime::block_on(async {
            let client = TestClient::new(app());
            let req = http::Request::post("/echo")
                .body(String::from("ping"))
                .unwrap();
            assert_eq!(text(client.send(req).await).await, "ping");
        });
    }

    #[test]
    fn jobs_wait_for_run_jobs_and_include_the_ones_they_spawn() {
        crate::runtime::block_on(async {
            let client = TestClient::new(app());
            let response = client.send(http::Request::post("/later").body(Body::empty()).unwrap());
            assert_eq!(response.await.status(), StatusCode::ACCEPTED);
            assert_eq!(client.states().expect::<Hits>().0.get(), 0);
            client.run_jobs().await;
            assert_eq!(client.states().expect::<Hits>().0.get(), 11);
        });
    }

    #[test]
    #[should_panic(expected = "Hits")]
    fn an_app_that_lacks_a_state_that_a_route_needs_is_rejected() {
        let (router, _) = app();
        TestClient::new(router);
    }
}
