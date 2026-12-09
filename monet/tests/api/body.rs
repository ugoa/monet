use std::io;

use bytes::Bytes;
use http_body_util::BodyExt;
use monet::{body::Body, stream};

#[test]
fn a_stream_body_sends_each_chunk_and_ends_early_on_an_error() {
    let chunks = stream::iter([Ok::<_, io::Error>("one, "), Ok("two")]);
    let body = monet::block_on(Body::from_stream(chunks).collect()).unwrap();
    assert_eq!(body.to_bytes(), "one, two");

    let chunks = stream::iter([
        Ok(Bytes::from_static(b"partial")),
        Err(io::Error::other("the disk failed")),
    ]);
    let mut body = Body::from_stream(chunks);
    monet::block_on(async {
        let first = body.frame().await.unwrap().unwrap();
        assert_eq!(first.into_data().unwrap(), "partial");
        let err = body.frame().await.unwrap().unwrap_err();
        assert!(err.to_string().contains("the disk failed"), "{err}");
    });
}
