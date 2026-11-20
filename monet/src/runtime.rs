//! Runtime-specific code: worker runtimes, connections and file reads.

use std::future::Future;

#[cfg(not(any(feature = "tokio-rt", feature = "compio-rt")))]
compile_error!("monet needs a runtime: enable the `tokio-rt` (default) or the `compio-rt` feature");

// compio wins when both features are on: a crate that asks for `compio-rt` gets it, even if
// another crate in the build turns on the default `tokio-rt`.
#[cfg(feature = "compio-rt")]
mod compio;
#[cfg(feature = "compio-rt")]
use self::compio as imp;

#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
mod tokio;
#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
use self::tokio as imp;

pub(crate) use imp::{connection, fs, sleep};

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
    /// Whenever `compio-rt` is on, compio is the runtime, even if `tokio-rt` is on too.
    #[cfg(feature = "compio-rt")]
    #[test]
    fn compio_is_picked_whenever_compio_rt_is_on() {
        super::block_on(async {
            assert!(::compio::runtime::Runtime::try_with_current(|_| ()).is_ok());
            #[cfg(feature = "tokio-rt")]
            assert!(::tokio::runtime::Handle::try_current().is_err());
        });
    }

    /// With only `tokio-rt` on, tokio is the runtime.
    #[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
    #[test]
    fn tokio_is_picked_when_only_tokio_rt_is_on() {
        super::block_on(async { assert!(::tokio::runtime::Handle::try_current().is_ok()) });
    }
}
