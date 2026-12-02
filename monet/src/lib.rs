#[macro_use]
mod macros;

mod acceptor;
pub mod body;
#[cfg(feature = "cookie")]
mod cookies;
pub mod error;
pub mod handler;
#[cfg(feature = "http2")]
mod http2;
pub mod logging;
pub mod middleware;
#[cfg(feature = "multipart")]
pub mod multipart;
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
pub mod test;
pub mod types;
#[cfg(feature = "view")]
pub mod view;
#[cfg(feature = "ws")]
pub mod websocket;
mod worker;

#[cfg(feature = "compio-rt")]
pub use ::compio as rt;

#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
pub use ::tokio as rt;

pub use ::futures_concurrency as fc;
/// The `rustls` that [`Server::bind_tls`] takes a configuration of.
#[cfg(feature = "tls")]
pub use ::rustls;

/// Streams and their combinators, re-exported from `futures-util`: the `Stream` and `StreamExt`
/// traits, and ways to make a stream, such as `iter` and `unfold`. [`Sse`](crate::sse::Sse) and
/// [`Body::from_stream`](crate::body::Body::from_stream) take streams, and a WebSocket is one.
pub use ::futures_util::stream;

/// The `cookie` crate, for building the cookies that a response sets, such as
/// `Cookie::build(("session", id)).http_only(true)`. A handler reads the request's cookies with
/// [`Request::cookie`] and [`Request::cookies`].
#[cfg(feature = "cookie")]
pub use ::cookie;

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
    state::States,
    types::{Form, Json, Path},
    worker::Worker,
};

#[cfg(feature = "compression")]
pub use crate::middleware::compression::Compression;
#[cfg(unix)]
pub use crate::runtime::signal;
#[cfg(feature = "view")]
pub use crate::{error::RenderError, view::View};

pub(crate) const NEVER_FAIL: &str = "Shall never fail. File a bug if it does";
