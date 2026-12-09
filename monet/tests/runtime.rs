use monet::fc::prelude::*;

#[test]
fn block_on_runs_futures_joined_with_fc() {
    let (a, b) = monet::block_on(async { (async { 1 }, async { 2 }).join().await });
    assert_eq!((a, b), (1, 2));
}

#[cfg(feature = "compio-rt")]
#[test]
fn compio_is_picked_whenever_compio_rt_is_on() {
    monet::block_on(async {
        assert!(::compio::runtime::Runtime::try_with_current(|_| ()).is_ok());
        #[cfg(feature = "tokio-rt")]
        assert!(::tokio::runtime::Handle::try_current().is_err());
    });
}

#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
#[test]
fn tokio_is_picked_when_only_tokio_rt_is_on() {
    monet::block_on(async { assert!(::tokio::runtime::Handle::try_current().is_ok()) });
}
