#[macro_use]
mod macros;

pub mod router;
pub mod body;
pub mod handler;
pub mod middleware;
pub mod request;
pub mod response;
pub mod state;
pub mod error;
pub mod serve_dir;
pub mod server;
pub mod sse;

#[doc(hidden)]
pub mod test_util;

mod runtime;
mod acceptor;
mod job;
mod worker;
mod wrappers;
mod shutdown;

#[cfg(feature = "cookie")]
mod cookies;

#[cfg(feature = "http2")]
mod http2;

#[cfg(feature = "view")]
pub mod view;

#[cfg(feature = "multipart")]
pub mod multipart;

#[cfg(feature = "ws")]
pub mod websocket;

pub use crate::{
    error::{
        BodyError, BoxError, BytesError, FormError, JsonError, PathError, QueryError, Rejection,
        find_rejection,
    },
    handler::Handler,
    middleware::{Middleware, body_limit::BodyLimit, cors::Cors, timeout::Timeout},
    request::Request,
    response::{ErrorResponse, IntoResponse, Response, ResponseFut},
    router::{Next, Router, get, post},
    runtime::block_on,
    serve_dir::{ServeDir, ServeFile},
    server::{Bound, IntoApp, ListenAddr, Server, Unbound},
    shutdown::ShutdownHandle,
    state::State,
    worker::Worker,
    wrappers::{Form, Html, Json, Path, Query, Redirect},
};

#[cfg(feature = "cookie")]
pub use ::cookie;

#[cfg(feature = "compression")]
pub use crate::middleware::compression::Compression;

#[cfg(unix)]
pub use crate::runtime::signal;

#[cfg(feature = "view")]
pub use crate::{
    error::RenderError,
    view::{Context, Page, Rendered, View},
};

#[cfg(feature = "tls")]
pub use ::rustls;

#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
pub use ::tokio as rt;

#[cfg(feature = "compio-rt")]
pub use ::compio as rt;

#[cfg(all(feature = "tls", feature = "compio-rt"))]
use tokio_rustls as _;

pub use ::futures_concurrency as fc;

pub use ::futures_util::stream;

pub(crate) const NEVER_FAIL: &str = "Shall never fail. File a bug if it does";
