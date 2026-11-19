//! Runtime-specific code: worker runtimes, listeners and file reads.

use std::{future::Future, io, net::SocketAddr};

use socket2::{Domain, Protocol, Socket, Type};

#[cfg(not(any(feature = "tokio-rt", feature = "compio-rt")))]
compile_error!("monet needs a runtime: enable the `tokio-rt` (default) or the `compio-rt` feature");

#[cfg(feature = "tokio-rt")]
mod tokio;
#[cfg(feature = "tokio-rt")]
use self::tokio as imp;

#[cfg(all(feature = "compio-rt", not(feature = "tokio-rt")))]
mod compio;
#[cfg(all(feature = "compio-rt", not(feature = "tokio-rt")))]
use self::compio as imp;

pub(crate) use imp::{Listener, fs};

/// Runs a future to completion on a new single-threaded runtime, then drops the runtime.
///
/// Use it in `main` for startup work before [`Server::run`](crate::Server::run). Join futures with
/// [`fc`](crate::fc) to run them concurrently.
///
/// ```
/// use monet::fc::prelude::*;
///
/// let (a, b) = monet::block_on(async { (async { 1 }, async { 2 }).join().await });
/// assert_eq!((a, b), (1, 2));
/// ```
pub fn block_on<F: Future>(future: F) -> F::Output {
    imp::block_on(future)
}

/// Binds a listening socket. With `reuse_port`, each worker binds its own socket to the same port.
pub(crate) fn bind(addr: SocketAddr, reuse_port: bool, backlog: i32) -> io::Result<Listener> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    #[cfg(unix)]
    socket.set_reuse_port(reuse_port)?;
    #[cfg(not(unix))]
    let _ = reuse_port;
    socket.bind(&addr.into())?;
    socket.listen(backlog)?;
    Listener::from_std(socket.into())
}

#[cfg(test)]
mod tests {
    /// Whenever `tokio-rt` is on, tokio is the runtime.
    #[cfg(feature = "tokio-rt")]
    #[test]
    fn tokio_is_picked_whenever_tokio_rt_is_on() {
        super::block_on(async { assert!(::tokio::runtime::Handle::try_current().is_ok()) });
    }
}
