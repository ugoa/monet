use std::io::Read;

use http::{StatusCode, header};
use http_body_util::BodyExt;
use monet::{
    Body, Request, Response, Router, middleware::Compression, response::IntoResponse, router::get,
    stream, test_util::TestClient,
};

fn text() -> String {
    "the quick brown fox jumps over the lazy dog\n".repeat(100)
}

async fn long_text(_req: Request) -> String {
    text()
}

async fn short_text(_req: Request) -> &'static str {
    "short"
}

async fn png(_req: Request) -> Response {
    ([(header::CONTENT_TYPE, "image/png")], text()).into_response()
}

async fn tagged(_req: Request) -> Response {
    ([(header::ETAG, "\"v1\"")], text()).into_response()
}

async fn no_transform(_req: Request) -> Response {
    ([(header::CACHE_CONTROL, "public, no-transform")], text()).into_response()
}

async fn streamed(_req: Request) -> Response {
    let chunks = stream::iter(["first chunk ", "second chunk"].map(Ok::<_, std::io::Error>));
    (
        [(header::CONTENT_TYPE, "text/plain")],
        Body::from_stream(chunks),
    )
        .into_response()
}

async fn events(_req: Request) -> Response {
    ([(header::CONTENT_TYPE, "text/event-stream")], text()).into_response()
}

async fn varied(_req: Request) -> Response {
    ([(header::VARY, "Accept-Encoding")], text()).into_response()
}

async fn not_modified(_req: Request) -> Response {
    (StatusCode::NOT_MODIFIED, [(header::ETAG, "\"v1\"")]).into_response()
}

fn send(path: &str, accept: Option<&str>) -> Response {
    let accept = accept.map(|accept| (header::ACCEPT_ENCODING.as_str(), accept));
    send_with(path, accept.as_slice())
}

fn send_with(path: &str, request_headers: &[(&str, &str)]) -> Response {
    let client = TestClient::new(
        Router::new()
            .at("/long", get(long_text))
            .at("/short", get(short_text))
            .at("/png", get(png))
            .at("/tagged", get(tagged))
            .at("/no-transform", get(no_transform))
            .at("/streamed", get(streamed))
            .at("/events", get(events))
            .at("/varied", get(varied))
            .at("/not-modified", get(not_modified))
            .wrap(Compression::new()),
    );
    let mut req = client.get(path);
    for (name, value) in request_headers {
        req = req.header(*name, *value);
    }
    monet::block_on(req)
}

fn body(resp: Response) -> Vec<u8> {
    monet::block_on(monet::test_util::bytes(resp)).to_vec()
}

fn decode(encoding: &str, data: &[u8]) -> String {
    let mut out = String::new();
    match encoding {
        "br" => brotli::Decompressor::new(data, 4096).read_to_string(&mut out),
        "gzip" => flate2::read::GzDecoder::new(data).read_to_string(&mut out),
        "deflate" => flate2::read::ZlibDecoder::new(data).read_to_string(&mut out),
        "zstd" => zstd::stream::read::Decoder::new(data)
            .unwrap()
            .read_to_string(&mut out),
        other => panic!("unexpected encoding {other}"),
    }
    .unwrap();
    out
}

#[test]
fn each_encoding_round_trips() {
    for encoding in ["br", "zstd", "gzip", "deflate"] {
        let resp = send("/long", Some(encoding));
        assert_eq!(resp.status(), StatusCode::OK);
        let headers = resp.headers();
        assert_eq!(headers[header::CONTENT_ENCODING], encoding);
        assert_eq!(headers[header::VARY], "accept-encoding");
        assert!(!headers.contains_key(header::CONTENT_LENGTH));
        let compressed = body(resp);
        assert!(
            compressed.len() < text().len() / 4,
            "{encoding} didn't compress"
        );
        assert_eq!(decode(encoding, &compressed), text());
    }
}

#[test]
fn the_client_weights_pick_the_encoding() {
    let pick = |accept: &str| {
        let resp = send("/long", Some(accept));
        let encoding = resp.headers().get(header::CONTENT_ENCODING);
        encoding.map(|encoding| encoding.to_str().unwrap().to_owned())
    };
    assert_eq!(pick("gzip, deflate, br, zstd").as_deref(), Some("zstd"));
    assert_eq!(pick("gzip, deflate, br").as_deref(), Some("br"));
    assert_eq!(pick("x-gzip").as_deref(), Some("gzip"));
    assert_eq!(
        pick("br;q=abc, gzip").as_deref(),
        Some("gzip"),
        "an invalid weight"
    );
    assert_eq!(pick("identity, gzip;q=0.5"), None);
    assert_eq!(pick("gzip;q=1.0, br;q=0.5").as_deref(), Some("gzip"));
    assert_eq!(pick("br;q=0, *").as_deref(), Some("zstd"));
    assert_eq!(pick("*;q=0, deflate").as_deref(), Some("deflate"));
    assert_eq!(pick("identity"), None);
    assert_eq!(pick("GZIP").as_deref(), Some("gzip"));
}

#[test]
fn a_response_that_isnt_compressed_still_varies_on_accept_encoding() {
    let resp = send("/long", None);
    assert!(!resp.headers().contains_key(header::CONTENT_ENCODING));
    assert_eq!(resp.headers()[header::VARY], "accept-encoding");
    assert_eq!(body(resp), text().as_bytes());
}

#[test]
fn small_bodies_binary_types_event_streams_and_no_transform_are_left_alone() {
    for path in ["/short", "/png", "/events", "/no-transform"] {
        let resp = send(path, Some("gzip"));
        assert!(
            !resp.headers().contains_key(header::CONTENT_ENCODING),
            "{path}"
        );
        assert!(!resp.headers().contains_key(header::VARY), "{path}");
    }
}

#[test]
fn vary_is_added_only_once() {
    let resp = send("/varied", Some("gzip"));
    assert_eq!(resp.headers()[header::CONTENT_ENCODING], "gzip");
    assert_eq!(resp.headers().get_all(header::VARY).iter().count(), 1);
}

#[test]
fn a_304_for_the_compressed_copy_carries_the_weak_etag() {
    let accept = ("accept-encoding", "gzip");
    let resp = send_with("/not-modified", &[accept, ("if-none-match", "W/\"v1\"")]);
    assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(resp.headers()[header::ETAG], "W/\"v1\"");

    // A client that holds the uncompressed copy keeps the strong tag.
    let resp = send_with("/not-modified", &[accept, ("if-none-match", "\"v1\"")]);
    assert_eq!(resp.headers()[header::ETAG], "\"v1\"");
}

#[test]
fn a_strong_etag_becomes_weak() {
    let resp = send("/tagged", Some("gzip"));
    assert_eq!(resp.headers()[header::ETAG], "W/\"v1\"");
}

#[test]
fn each_chunk_of_a_stream_can_be_decoded_when_it_arrives() {
    let resp = send("/streamed", Some("deflate"));
    assert_eq!(resp.headers()[header::CONTENT_ENCODING], "deflate");
    let mut body = resp.into_body();
    let first = monet::block_on(body.frame()).unwrap().unwrap();
    let mut decoder = flate2::Decompress::new(true);
    let mut out = Vec::with_capacity(64);
    decoder
        .decompress_vec(
            first.data_ref().unwrap(),
            &mut out,
            flate2::FlushDecompress::Sync,
        )
        .unwrap();
    assert_eq!(out, b"first chunk ");
}
