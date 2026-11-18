pub mod body;
pub mod error;
pub mod handler;
pub mod job;
pub mod listener;
pub mod logging;
pub mod request;
pub mod response;
pub mod router;
pub mod server;
pub mod state;
pub mod types;

pub use crate::{
    error::{BodyError, BoxError, Error},
    handler::{
        Endpoint, Middleware, endpoint::serve_dir::ServeDir, middleware::catch_panic::CatchPanic,
    },
    job::spawn,
    request::Request,
    response::{IntoResponse, Response},
    router::{Chain, Router, get, post},
    server::{IntoApp, ListenAddr, Server, Unbound},
    state::StateSet,
    types::{Form, Json, Path},
};

pub(crate) const NEVER_FAIL: &str = "Should never fail. Please file a bug if it does";
