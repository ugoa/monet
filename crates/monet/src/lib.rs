pub mod body;
pub mod error;
pub mod handler;
pub mod listener;
pub mod logging;
pub mod request;
pub mod response;
pub mod router;
pub mod server;
pub mod types;

pub use crate::{
    error::{BodyError, BoxError, Error},
    handler::{
        Endpoint, IntoEndpoint, IntoMiddleware, Middleware, endpoint::serve_dir::ServeDir,
        middleware::catch_panic::CatchPanic,
    },
    request::Request,
    response::{IntoResponse, Response},
    router::{Chain, Router, get, post},
    server::{
        IntoApp, NoState, Server, StateInit, Unbound, run,
        run_with_single_thread, spawn,
    },
    types::{Form, Json, Path},
};

pub(crate) const NEVEL_FAIL: &str = "Should never fail. Please file a bug if it does";
