//! Runtime-specific code: worker runtimes, connections and file reads.

use std::future::Future;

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

pub(crate) use imp::{connection, fs};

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

#[cfg(test)]
mod tests {
    /// Whenever `tokio-rt` is on, tokio is the runtime.
    #[cfg(feature = "tokio-rt")]
    #[test]
    fn tokio_is_picked_whenever_tokio_rt_is_on() {
        super::block_on(async { assert!(::tokio::runtime::Handle::try_current().is_ok()) });
    }
}
