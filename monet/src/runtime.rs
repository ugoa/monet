//! The runtime-specific parts of monet: creating a worker's runtime, its listener, and the file
//! reads of `ServeDir`. The rest of the crate goes through this module only. The runtime crate
//! itself is public as [`crate::rt`].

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

/// Runs `future` to completion on a new single-threaded runtime, on the current thread.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    imp::block_on(future)
}

/// A listening socket for `addr`. With `reuse_port`, every worker binds its own socket to the
/// same port and the kernel spreads connections across them (macOS doesn't balance them).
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
    /// With both features on, as well as with `tokio-rt` alone, the worker runs on tokio.
    #[cfg(feature = "tokio-rt")]
    #[test]
    fn tokio_is_picked_whenever_tokio_rt_is_on() {
        super::block_on(async { assert!(::tokio::runtime::Handle::try_current().is_ok()) });
    }
}
