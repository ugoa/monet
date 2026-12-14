//! Testing an app without starting a server. It is for monet's own tests, and not part of the
//! public API: the tests in `monet/tests` turn it on with the `__private` feature.
//!
//! A [`TestClient`] sends requests straight to a router, with the state that a worker would give
//! it, so a test needs no port and no client. It runs on the test's own thread, on whichever
//! runtime the test starts, such as [`block_on`](crate::block_on).
//!
//! ```
//! use monet::{Request, Router, State, router::get, test_util::TestClient};
//!
//! struct Greeting(&'static str);
//!
//! let router = Router::new().at("/", get(async |_: Request, greeting: &Greeting| greeting.0));
//! let client = TestClient::new((router, State::new().add(Greeting("hello"))));
//! monet::block_on(async {
//!     let response = client.get("/").await;
//!     assert_eq!(response.status(), 200);
//!     assert_eq!(monet::test_util::text(response).await, "hello");
//! });
//! ```
//!
//! The common methods of HTTP have their own calls, such as [`TestClient::post`], and
//! [`TestClient::request`] takes any method. Each returns a [`TestRequest`], which takes headers
//! and a body before it's awaited:
//!
//! ```
//! # use monet::{Request, Router, router::post, test_util::TestClient};
//! let router = Router::new().at("/echo", post(async |req: Request| req.into_bytes().await.unwrap()));
//! let client = TestClient::new(router);
//! monet::block_on(async {
//!     let response = client
//!         .post("/echo")
//!         .header("content-type", "text/plain")
//!         .body("ping")
//!         .await;
//!     assert_eq!(monet::test_util::text(response).await, "ping");
//! });
//! ```

use std::{
    future::{IntoFuture, poll_fn},
    rc::Rc,
    task::Poll,
};

use futures::future::LocalBoxFuture;
use futures_concurrency::future::FutureGroup;
use http::{HeaderName, HeaderValue, Method};
use http_body_util::BodyExt;

use crate::{
    Request, Response, Router, ShutdownHandle, State, Worker, body::Body, response::ResponseFut,
    shutdown::Control, worker::Queue,
};

/// Server types that the tests in `monet/tests` name, which the crate root does not export.
pub use crate::server::{AppFactory, Bound, IntoApp};

/// Checks that `state` has every state that `router` needs, as a worker does when it starts.
pub fn validate(router: &Router, state: &State) -> Result<(), String> {
    router.validate(state)
}

/// Sends requests to an app's router, as a worker of a running server would.
///
/// Its state is the app's, with the [`Worker`] and [`ShutdownHandle`] that a worker adds, so a
/// handler that spawns a background task works as it does in a server. The tasks wait until
/// [`run_tasks`](Self::run_tasks) runs them.
pub struct TestClient {
    router: Router,
    state: State,
    queue: Rc<Queue>,
}

impl TestClient {
    /// Takes the app as a server's initializer returns it: a router, or a router and its state.
    ///
    /// # Panics
    ///
    /// If a route needs a state that the app doesn't provide, as a server does at start.
    pub fn new(app: impl IntoApp) -> Self {
        let (router, mut state) = app.into_app();
        if !state.contains::<ShutdownHandle>() {
            state = state.add(ShutdownHandle(Control::new()));
        }
        let (worker, queue) = Worker::new();
        let state = state.add(worker);
        if let Err(message) = router.validate(&state) {
            panic!("{message}");
        }
        queue.set_state(&state);
        Self {
            router,
            state,
            queue,
        }
    }

    /// Sends a request, such as one that `http::Request::builder()` builds, and returns the
    /// response. The request has no peer address and didn't come over TLS. The response to a
    /// `HEAD` request has no body, and a gRPC call gets a gRPC status, as on a connection.
    pub fn send(&self, req: impl Into<Request>) -> ResponseFut<'_> {
        let req = req.into();
        let head = req.method() == Method::HEAD;
        #[cfg(feature = "grpc")]
        let grpc = crate::grpc::GrpcCall::of(req.headers());
        let response = self.router.dispatch(req, &self.state);
        Box::pin(async move {
            #[cfg(feature = "grpc")]
            let Ok::<_, std::convert::Infallible>(mut response) =
                crate::grpc::until_deadline(grpc.as_ref(), async { Ok(response.await) }).await;
            #[cfg(not(feature = "grpc"))]
            let mut response = response.await;
            if head {
                *response.body_mut() = Body::empty();
            }
            #[cfg(feature = "grpc")]
            if let Some(call) = &grpc {
                response = crate::grpc::finish(call, response).await;
            }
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
        let mut tasks = FutureGroup::<LocalBoxFuture<'_, ()>>::new();
        poll_fn(|cx| {
            // Each poll starts the tasks that were queued, so the last one leaves the queue empty.
            while self.queue.poll(cx, &self.state, &mut tasks).is_ready() {}
            if tasks.is_empty() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    /// The state that handlers get, to check what a request changed.
    pub fn state(&self) -> &State {
        &self.state
    }
}

/// A request that a [`TestClient`] sends once it's awaited.
#[must_use = "a request is sent only once it's awaited"]
pub struct TestRequest<'a> {
    client: &'a TestClient,
    builder: http::request::Builder,
    body: Body,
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
