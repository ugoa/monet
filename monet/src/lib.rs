mod acceptor;
pub mod body;
pub mod error;
pub mod handler;
pub mod logging;
pub mod middleware;
mod on_ready;
pub mod request;
pub mod response;
pub mod router;
mod runtime;
pub mod server;
mod shutdown;
pub mod state;
pub mod types;
mod worker;

/// The runtime crate monet runs on: tokio (`tokio-rt`, the default) or compio (`compio-rt`), at the
/// version the workers use. Each worker runs its own single-threaded runtime.
#[cfg(feature = "compio-rt")]
pub use ::compio as rt;
/// [futures-concurrency](https://docs.rs/futures-concurrency), the version monet uses. It works on
/// any runtime.
///
/// ```
/// use monet::fc::prelude::*;
///
/// # async fn f() {
/// let (a, b) = (async { 1 }, async { 2 }).join().await;
/// # }
/// ```
pub use ::futures_concurrency as fc;
/// The runtime crate monet runs on: tokio (`tokio-rt`, the default) or compio (`compio-rt`), at the
/// version the workers use. Each worker runs its own single-threaded runtime.
#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
pub use ::tokio as rt;

pub use crate::{
    error::{BodyError, BoxError, Error},
    handler::{Handler, serve_dir::ServeDir},
    middleware::{Middleware, catch_panic::CatchPanic},
    request::Request,
    response::{IntoResponse, Response, ResponseFuture},
    router::{Next, Router, get, post},
    runtime::block_on,
    server::{IntoApp, ListenAddr, Server, Unbound},
    shutdown::ShutdownHandle,
    state::States,
    types::{Form, Json, Path},
    worker::Worker,
};

pub(crate) const NEVER_FAIL: &str = "Should never fail. Please file a bug if it does";
