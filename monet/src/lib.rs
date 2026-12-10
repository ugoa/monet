#![doc = include_str!("docs/lib.md")]

#[macro_use]
mod macros;

pub mod router;
pub mod response;
pub mod sse;

mod body;
mod error;
mod handler;
mod middleware;
mod request;
mod serve_dir;
mod server;
mod state;

#[cfg(feature = "__private")]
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

#[doc(inline)]
pub use crate::{
    body::Body,
    error::{
        BodyError, BoxError, BytesError, FormError, JsonError, PathError, QueryError, Rejection,
        find_rejection,
    },
    handler::{Handler, IntoHandler},
    middleware::{IntoMiddleware, Middleware, body_limit::BodyLimit, cors::Cors, timeout::Timeout},
    request::{Extensions, Parts, Request},
    response::{ErrorResponse, IntoResponse, Response, ResponseFut},
    router::{Next, Router},
    runtime::block_on,
    serve_dir::{ServeDir, ServeFile},
    server::{AppFactory, Bound, IntoApp, IsBound, ListenAddr, Server, Unbound},
    shutdown::ShutdownHandle,
    sse::Sse,
    state::{State, StateType},
    worker::Worker,
    wrappers::{Form, Html, Json, Path, Query, Redirect},
};

#[cfg(feature = "cookie")]
pub use ::cookie;

#[cfg(feature = "compression")]
#[doc(inline)]
pub use crate::middleware::compression::Compression;

#[cfg(unix)]
#[doc(inline)]
pub use crate::runtime::signal;

#[cfg(feature = "view")]
#[doc(inline)]
pub use crate::{
    error::RenderError,
    view::{Context, Page, Rendered, View},
};

#[cfg(feature = "tls")]
pub use ::rustls;

#[cfg(feature = "compio-rt")]
pub use ::compio as rt;
#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
pub use ::tokio as rt;

// `tls` turns on tokio-rustls for both runtimes, but only the tokio one uses it. This keeps
// cargo's `unused_dependencies` lint quiet on compio.
#[cfg(all(feature = "tls", feature = "compio-rt"))]
use tokio_rustls as _;

pub use ::futures_concurrency as fc;

pub use ::futures_util::stream;

pub(crate) const NEVER_FAIL: &str = "Shall never fail. File a bug if it does";
