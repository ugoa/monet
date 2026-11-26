#[macro_use]
mod macros;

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
pub mod serve_dir;
pub mod server;
mod shutdown;
pub mod sse;
pub mod state;
pub mod types;
#[cfg(feature = "ws")]
pub mod websocket;
mod worker;

#[cfg(feature = "compio-rt")]
pub use ::compio as rt;
pub use ::futures_concurrency as fc;
#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
pub use ::tokio as rt;

pub use crate::{
    error::{BodyError, BoxError, BytesError, Error, FormError, JsonError, PathError, QueryError},
    handler::Handler,
    middleware::{Middleware, body_limit::BodyLimit, timeout::Timeout},
    request::Request,
    response::{ErrorResponse, IntoResponse, Response, ResponseFut},
    router::{Next, Router, get, post},
    runtime::block_on,
    serve_dir::{ServeDir, ServeFile},
    server::{IntoApp, ListenAddr, Server, Unbound},
    shutdown::ShutdownHandle,
    state::States,
    types::{Form, Json, Path},
    worker::Worker,
};

#[cfg(unix)]
pub use crate::runtime::signal;

pub(crate) const NEVER_FAIL: &str = "Shall never fail. File a bug if it does";
