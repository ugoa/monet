#![doc = include_str!("docs/lib.md")]

#[macro_use]
mod macros;

pub mod router;
pub mod response;
pub mod sse;
pub mod middleware;
pub mod error;

mod body;
mod content_encoding;
mod handler;
mod request;
mod serve_dir;
mod server;
mod state;

#[cfg(feature = "__private")]
#[doc(hidden)]
pub mod test_util;

mod runtime;
mod acceptor;
mod worker;
mod wrappers;
mod control;

#[cfg(feature = "cookie")]
mod cookies;

#[cfg(feature = "http2")]
mod http2;

#[cfg(feature = "view")]
pub mod view;

#[cfg(feature = "multipart")]
pub mod multipart;

#[cfg(feature = "websocket")]
pub mod websocket;

#[cfg(feature = "grpc")]
pub mod grpc;

#[doc(inline)]
pub use crate::{
    body::Body,
    control::{Control, ShutdownTriggered},
    handler::{Handler, IntoHandler},
    middleware::{Middleware, Next},
    request::{Extensions, Parts, Request},
    response::{ErrorResponse, IntoResponse, Response},
    router::Router,
    runtime::block_on,
    serve_dir::{ServeDir, ServeFile},
    server::Server,
    sse::Sse,
    state::{State, StateType},
    worker::Worker,
    wrappers::{Form, Html, Json, Path, Query, Redirect},
};

#[cfg(feature = "cookie")]
pub use ::cookie;

#[cfg(unix)]
#[doc(inline)]
pub use crate::runtime::signal;

#[cfg(feature = "view")]
#[doc(inline)]
pub use crate::view::{Context, Page, Rendered, View};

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

pub use ::http;

pub use ::futures::stream;

pub(crate) const NEVER_FAIL: &str = "Shall never fail. File a bug if it does";
