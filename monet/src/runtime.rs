use std::future::Future;

#[cfg(not(any(feature = "tokio-rt", feature = "compio-rt")))]
compile_error!("monet needs a runtime: enable the `tokio-rt` (default) or the `compio-rt` feature");

#[cfg(feature = "compio-rt")]
mod compio;
#[cfg(feature = "compio-rt")]
use self::compio as imp;

#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
mod tokio;
#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
use self::tokio as imp;

pub(crate) use imp::{connection, fs, sleep};

pub fn block_on<F: Future>(future: F) -> F::Output {
    imp::block_on(future)
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "compio-rt")]
    #[test]
    fn compio_is_picked_whenever_compio_rt_is_on() {
        super::block_on(async {
            assert!(::compio::runtime::Runtime::try_with_current(|_| ()).is_ok());
            #[cfg(feature = "tokio-rt")]
            assert!(::tokio::runtime::Handle::try_current().is_err());
        });
    }

    #[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
    #[test]
    fn tokio_is_picked_when_only_tokio_rt_is_on() {
        super::block_on(async { assert!(::tokio::runtime::Handle::try_current().is_ok()) });
    }
}
