#[macro_use]
mod macros;

mod acceptor;
pub mod body;
pub mod error;
pub mod handler;
mod job;
pub mod middleware;
pub mod request;
pub mod response;
pub mod router;
mod runtime;
pub mod serve_dir;
pub mod server;
mod shutdown;
pub mod sse;
pub mod state;
#[doc(hidden)]
pub mod test_util;
mod worker;
mod wrappers;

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

#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
pub use ::tokio as rt;
#[cfg(feature = "compio-rt")]
pub use ::compio as rt;
#[cfg(feature = "cookie")]
pub use ::cookie;
#[cfg(feature = "tls")]
pub use ::rustls;
// `tls` turns on tokio-rustls for every runtime, since a dependency can't need two features at
// once, but only the tokio runtime uses it.
#[cfg(all(feature = "tls", feature = "compio-rt"))]
use tokio_rustls as _;
pub use ::futures_concurrency as fc;
pub use ::futures_util::stream;

#[cfg(feature = "compression")]
pub use crate::middleware::compression::Compression;
#[cfg(unix)]
pub use crate::runtime::signal;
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
#[cfg(feature = "view")]
pub use crate::{
    error::RenderError,
    view::{Context, Page, Rendered, View},
};

pub(crate) const NEVER_FAIL: &str = "Shall never fail. File a bug if it does";
