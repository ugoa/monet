//! The public API, tested without a running server. It is one program with a module for each part,
//! because each file directly in `tests` is a program of its own, which takes time to link.

mod body;
mod cors;
mod csrf;
mod error;
mod request_id;
mod response;
mod router;
mod serve_dir;
mod serve_file;
mod sse;
mod state;
mod test_client;
mod timeout;
mod worker;

#[cfg(feature = "compression")]
mod compression;
#[cfg(feature = "cookie")]
mod cookies;
#[cfg(feature = "grpc")]
mod grpc;
#[cfg(feature = "multipart")]
mod multipart;
#[cfg(feature = "view")]
mod view;
#[cfg(feature = "websocket")]
mod websocket;
