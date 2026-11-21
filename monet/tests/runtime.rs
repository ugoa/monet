use monet::fc::prelude::*;

#[test]
fn block_on_runs_futures_joined_with_fc() {
    let (a, b) = monet::block_on(async { (async { 1 }, async { 2 }).join().await });
    assert_eq!((a, b), (1, 2));
}
