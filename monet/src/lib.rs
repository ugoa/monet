pub mod body;
pub mod error;
pub mod handler;
pub mod job;
pub mod logging;
pub mod middleware;
pub mod request;
pub mod response;
pub mod router;
mod runtime;
pub mod server;
pub mod state;
pub mod types;

pub use crate::{
    error::{BodyError, BoxError, Error},
    handler::{Handler, serve_dir::ServeDir},
    job::spawn,
    middleware::{Middleware, catch_panic::CatchPanic},
    request::Request,
    response::{IntoResponse, Response, ResponseFuture},
    router::{Chain, Router, get, post},
    server::{IntoApp, ListenAddr, Server, Unbound},
    state::States,
    types::{Form, Json, Path},
};

/// The async runtime that monet runs on, the very crate and version that the workers use: tokio
/// with the `tokio-rt` feature (the default), compio with `compio-rt`. Reach for anything it
/// offers, such as `rt::time::sleep`, without depending on the runtime crate yourself.
///
/// Each worker runs a single-threaded runtime of its own, so a task you spawn on it stays on
/// that worker. `monet::spawn` is the one that can borrow the worker's states.
#[cfg(all(feature = "compio-rt", not(feature = "tokio-rt")))]
pub use ::compio as rt;
/// The async runtime that monet runs on, the very crate and version that the workers use: tokio
/// with the `tokio-rt` feature (the default), compio with `compio-rt`. Reach for anything it
/// offers, such as `rt::time::sleep`, without depending on the runtime crate yourself.
///
/// Each worker runs a single-threaded runtime of its own, so a task you spawn on it stays on
/// that worker. `monet::spawn` is the one that can borrow the worker's states.
#[cfg(feature = "tokio-rt")]
pub use ::tokio as rt;

/// [futures-concurrency](https://docs.rs/futures-concurrency), the version that monet's worker loop
/// uses: join, race and merge futures and streams, and keep a group of them in a `FutureGroup`.
/// Unlike [`rt`], it works the same on every runtime.
///
/// ```
/// use monet::fc::prelude::*;
///
/// async fn load() -> (u32, &'static str) {
///     (async { 7 }, async { "monet" }).join().await
/// }
/// ```
pub use ::futures_concurrency as fc;

pub(crate) const NEVER_FAIL: &str = "Should never fail. Please file a bug if it does";
