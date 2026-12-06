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
//!
//! The common methods of HTTP have their own calls, such as [`TestClient::post`], and
//! [`TestClient::request`] takes any method. Each returns a [`TestRequest`], which takes headers
//! and a body before it's awaited:
//!
//! ```
//! # use monet::{Request, Router, post, test::TestClient};
//! let router = Router::new().at("/echo", post(async |req: Request| req.into_bytes().await.unwrap()));
//! let client = TestClient::new(router);
//! monet::block_on(async {
//!     let response = client
//!         .post("/echo")
//!         .header("content-type", "text/plain")
//!         .body("ping")
//!         .await;
//!     assert_eq!(monet::test::text(response).await, "ping");
//! });
//! ```

use std::{
    future::{IntoFuture, poll_fn},
    rc::Rc,
    task::Poll,
};

use futures_concurrency::future::FutureGroup;
use http::{HeaderName, HeaderValue, Method, StatusCode};
use http_body_util::BodyExt;

use crate::{
    IntoApp, Request, Response, ResponseFut, Router, ShutdownHandle, States, Worker,
    body::Body,
    shutdown::Control,
    worker::{Queue, TaskFut},
};

/// Sends requests to an app's router, as a worker of a running server would.
///
/// Its states are the app's, with the [`Worker`] and [`ShutdownHandle`] that a worker adds, so a
/// handler that spawns a background task works as it does in a server. The tasks wait until
/// [`run_tasks`](Self::run_tasks) runs them.
pub struct TestClient {
    router: Router,
    states: States,
    queue: Rc<Queue>,
}

impl TestClient {
    /// Takes the app as a server's initializer returns it: a router, or a router and its states.
    pub fn new(app: impl IntoApp) -> Self {
        let (router, mut states) = app.into_app();
        if !states.contains::<ShutdownHandle>() {
            states = states.add(ShutdownHandle(Control::new()));
        }
        let (worker, queue) = Worker::new();
        let states = states.add(worker);
        queue.set_states(&states);
        Self {
            router,
            states,
            queue,
        }
    }

    /// Sends a request, such as one that `http::Request::builder()` builds, and returns the
    /// response. The request has no peer address and didn't come over TLS. The response to a
    /// `HEAD` request has no body, as on a connection.
    pub fn send(&self, req: impl Into<Request>) -> ResponseFut<'_> {
        let req = req.into();
        let head = req.method() == Method::HEAD;
        let response = self.router.dispatch(&self.states, req);
        #[cfg(feature = "view")]
        let response = crate::view::scoped(self.states.get::<crate::View>().cloned(), response);
        if !head {
            return response;
        }
        Box::pin(async {
            let mut response = response.await;
            *response.body_mut() = Body::empty();
            response
        })
    }

    /// A request with `method` for `uri`, with no headers and an empty body until the
    /// [`TestRequest`] adds them. Awaiting it sends it.
    pub fn request(&self, method: Method, uri: &str) -> TestRequest<'_> {
        TestRequest {
            client: self,
            builder: http::Request::builder().method(method).uri(uri),
            body: Body::empty(),
        }
    }

    /// A `GET` request for `uri`. See [`request`](Self::request).
    pub fn get(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::GET, uri)
    }

    /// A `POST` request for `uri`. See [`request`](Self::request).
    pub fn post(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::POST, uri)
    }

    /// A `PUT` request for `uri`. See [`request`](Self::request).
    pub fn put(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::PUT, uri)
    }

    /// A `PATCH` request for `uri`. See [`request`](Self::request).
    pub fn patch(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::PATCH, uri)
    }

    /// A `DELETE` request for `uri`. See [`request`](Self::request).
    pub fn delete(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::DELETE, uri)
    }

    /// A `HEAD` request for `uri`. See [`request`](Self::request).
    pub fn head(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::HEAD, uri)
    }

    /// An `OPTIONS` request for `uri`. See [`request`](Self::request).
    pub fn options(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::OPTIONS, uri)
    }

    /// Runs the background tasks that handlers have spawned, and the tasks that those tasks spawn,
    /// until none is left.
    pub async fn run_tasks(&self) {
        let mut tasks = FutureGroup::<TaskFut<'_>>::new();
        poll_fn(|cx| {
            #[cfg(feature = "view")]
            crate::view::enter(self.states.get::<crate::View>().cloned());
            // Each poll starts the tasks that were queued, so the last one leaves the queue empty.
            while self.queue.poll(cx, &self.states, &mut tasks).is_ready() {}
            if tasks.is_empty() {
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

/// A request that a [`TestClient`] sends once it's awaited.
#[must_use = "a request is sent only once it's awaited"]
pub struct TestRequest<'a> {
    client: &'a TestClient,
    builder: http::request::Builder,
    body: Body,
}

#[cfg(test)]
pub(crate) fn send(req: TestRequest<'_>) -> (StatusCode, String) {
    crate::runtime::block_on(async {
        let resp = req.await;
        (resp.status(), text(resp).await)
    })
}

impl TestRequest<'_> {
    /// Adds a header. A header may appear more than once, as `Set-Cookie` does.
    ///
    /// Awaiting the request panics if the name or the value isn't valid in a header.
    pub fn header<K, V>(mut self, name: K, value: V) -> Self
    where
        HeaderName: TryFrom<K>,
        <HeaderName as TryFrom<K>>::Error: Into<http::Error>,
        HeaderValue: TryFrom<V>,
        <HeaderValue as TryFrom<V>>::Error: Into<http::Error>,
    {
        self.builder = self.builder.header(name, value);
        self
    }

    /// Sets the body, such as text, bytes, or a [`Body`] that streams.
    pub fn body(mut self, body: impl Into<Body>) -> Self {
        self.body = body.into();
        self
    }
}

impl<'a> IntoFuture for TestRequest<'a> {
    type Output = Response;
    type IntoFuture = ResponseFut<'a>;

    /// Sends the request.
    ///
    /// # Panics
    ///
    /// Panics if the URI or a header isn't valid.
    fn into_future(self) -> Self::IntoFuture {
        match self.builder.body(self.body) {
            Ok(req) => self.client.send(req),
            Err(e) => panic!("a test request that isn't valid: {e}"),
        }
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
                    // A task that spawns another one, which `run_tasks` waits for too.
                    worker.spawn(async |hits: &Hits, worker: &Worker| {
                        hits.0.set(hits.0.get() + 1);
                        // It waits once, so `run_tasks` has to wait for it.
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
    fn tasks_wait_for_run_tasks_and_include_the_ones_they_spawn() {
        crate::runtime::block_on(async {
            let client = TestClient::new(app());
            let response = client.post("/later");
            assert_eq!(response.await.status(), StatusCode::ACCEPTED);
            assert_eq!(client.states().expect::<Hits>().0.get(), 0);
            client.run_tasks().await;
            assert_eq!(client.states().expect::<Hits>().0.get(), 11);
        });
    }

    #[test]
    fn a_request_carries_its_method_headers_and_body() {
        async fn describe(req: Request) -> String {
            let tag = req.headers().get("x-tag").cloned();
            let method = req.method().clone();
            let body = req.into_bytes().await.unwrap();
            format!("{method} {tag:?} {body:?}")
        }
        let client = TestClient::new(Router::new().at("/any", crate::router::any(describe)));
        crate::runtime::block_on(async {
            let requests = [
                (client.get("/any"), "GET"),
                (client.post("/any"), "POST"),
                (client.put("/any"), "PUT"),
                (client.patch("/any"), "PATCH"),
                (client.delete("/any"), "DELETE"),
                (client.options("/any"), "OPTIONS"),
                (client.request(Method::TRACE, "/any"), "TRACE"),
            ];
            for (req, method) in requests {
                let response = req.header("x-tag", "t").body("b").await;
                assert_eq!(text(response).await, format!("{method} Some(\"t\") b\"b\""));
            }
            // A HEAD gets the headers of the GET, without its body.
            let response = client.head("/any").await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(text(response).await, "");
        });
    }

    #[test]
    #[should_panic(expected = "a test request that isn't valid")]
    fn awaiting_a_request_with_a_header_that_isnt_valid_panics() {
        let client = TestClient::new(app());
        let _ = crate::runtime::block_on(client.get("/hits").header("a b", "c"));
    }

    #[test]
    #[should_panic(expected = "no state of type `monet::test::tests::Hits`")]
    fn a_route_that_needs_a_missing_state_panics_when_it_runs() {
        let (router, _) = app();
        let client = TestClient::new(router);
        crate::runtime::block_on(client.get("/hits"));
    }
}
