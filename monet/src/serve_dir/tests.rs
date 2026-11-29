use std::{convert::Infallible, fs, io::Read};

use brotli::BrotliDecompress;
use bytes::Bytes;
use flate2::bufread::{DeflateDecoder, GzDecoder};
use http::{Method, Request, StatusCode, header, header::ALLOW};
use http_body::Body as HttpBody;
use http_body_util::BodyExt;

use crate::{
    Handler, IntoResponse, Response,
    body::Body,
    request::Parts,
    serve_dir::{ServeDir, ServeFile},
    state::States,
};

// Run each test on the runtime that monet picks, because the file system backend uses it.
#[cfg(feature = "compio-rt")]
pub(super) use compio::test as async_test;
#[cfg(not(feature = "compio-rt"))]
pub(super) use tokio::test as async_test;

pub(super) trait Oneshot {
    async fn oneshot(self, req: Request<Body>) -> Result<Response, Infallible>;
}

impl<H: Handler> Oneshot for H {
    async fn oneshot(self, req: Request<Body>) -> Result<Response, Infallible> {
        let (parts, body) = req.into_parts();
        let req = crate::Request {
            body,
            parts: Parts {
                method: parts.method,
                uri: parts.uri,
                version: parts.version,
                headers: parts.headers,
                extensions: Default::default(),
                hyper_extensions: parts.extensions,
                peer_addr: None,
                tls: false,
            },
        };
        Ok(self.call(&States::new(), req).await)
    }
}

pub(super) async fn to_bytes<T: HttpBody>(body: T) -> Result<Bytes, T::Error> {
    Ok(body.collect().await?.to_bytes())
}

/// Expected prefix of the decompressed content in precompressed test files.
const EXPECTED_CONTENT_PREFIX: &str = "Test file";

/// Root of the repository, relative to the working directory of the test binary.
const REPO_ROOT: &str = "..";
/// Directory containing test fixture files.
const TEST_FILES_DIR: &str = "../test-files";
/// Path to the repository README, used as a large test fixture.
const README_PATH: &str = "../README.md";

#[async_test]
async fn basic() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/markdown");

    let body = body_into_text(res.into_body()).await;

    let contents = std::fs::read_to_string(README_PATH).unwrap();
    assert_eq!(body, contents);
}

#[async_test]
async fn basic_with_index() {
    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::new(Body::empty());
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/html");

    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "<b>HTML!</b>\n");
}

#[async_test]
async fn head_request() {
    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::builder()
        .uri("/precompressed.txt")
        .method(Method::HEAD)
        .body(Body::empty())
        .unwrap();

    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-length"], "10");

    assert!(res.into_body().frame().await.is_none());
}

#[async_test]
async fn precompressed_head_request() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let req = Request::builder()
        .uri("/precompressed.txt")
        .header("Accept-Encoding", "gzip")
        .method(Method::HEAD)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-encoding"], "gzip");
    assert_eq!(res.headers()["content-length"], "30");

    assert!(res.into_body().frame().await.is_none());
}

#[async_test]
async fn precompressed_gzip() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let req = Request::builder()
        .uri("/precompressed.txt")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-encoding"], "gzip");

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let mut decoder = GzDecoder::new(&body[..]);
    let mut decompressed = String::new();
    decoder.read_to_string(&mut decompressed).unwrap();
    assert!(decompressed.starts_with(EXPECTED_CONTENT_PREFIX));
}

#[async_test]
async fn precompressed_br() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_br();

    let req = Request::builder()
        .uri("/precompressed.txt")
        .header("Accept-Encoding", "br")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-encoding"], "br");

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let mut decompressed = Vec::new();
    BrotliDecompress(&mut &body[..], &mut decompressed).unwrap();
    let decompressed = String::from_utf8(decompressed.to_vec()).unwrap();
    assert!(decompressed.starts_with(EXPECTED_CONTENT_PREFIX));
}

#[async_test]
async fn precompressed_deflate() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_deflate();
    let request = Request::builder()
        .uri("/precompressed.txt")
        .header("Accept-Encoding", "deflate,br")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(request).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-encoding"], "deflate");

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let mut decoder = DeflateDecoder::new(&body[..]);
    let mut decompressed = String::new();
    decoder.read_to_string(&mut decompressed).unwrap();
    assert!(decompressed.starts_with(EXPECTED_CONTENT_PREFIX));
}

#[async_test]
async fn unsupported_precompression_alogrithm_fallbacks_to_uncompressed() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let request = Request::builder()
        .uri("/precompressed.txt")
        .header("Accept-Encoding", "br")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(request).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert!(res.headers().get("content-encoding").is_none());

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.starts_with(EXPECTED_CONTENT_PREFIX));
}

#[async_test]
async fn only_precompressed_variant_existing() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let request = Request::builder()
        .uri("/only_gzipped.txt")
        .body(Body::empty())
        .unwrap();
    let res = svc.clone().oneshot(request).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Should reply with gzipped file if client supports it
    let request = Request::builder()
        .uri("/only_gzipped.txt")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(request).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-encoding"], "gzip");

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let mut decoder = GzDecoder::new(&body[..]);
    let mut decompressed = String::new();
    decoder.read_to_string(&mut decompressed).unwrap();
    assert!(decompressed.starts_with(EXPECTED_CONTENT_PREFIX));
}

#[async_test]
async fn missing_precompressed_variant_fallbacks_to_uncompressed() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let request = Request::builder()
        .uri("/missing_precompressed.txt")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(request).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    // Uncompressed file is served because compressed version is missing
    assert!(res.headers().get("content-encoding").is_none());

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.starts_with(EXPECTED_CONTENT_PREFIX));
}

#[async_test]
async fn missing_precompressed_variant_fallbacks_to_uncompressed_for_head_request() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let request = Request::builder()
        .uri("/missing_precompressed.txt")
        .header("Accept-Encoding", "gzip")
        .method(Method::HEAD)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(request).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-length"], "10");
    // Uncompressed file is served because compressed version is missing
    assert!(res.headers().get("content-encoding").is_none());

    assert!(res.into_body().frame().await.is_none());
}

#[async_test]
async fn precompressed_without_extension() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let request = Request::builder()
        .uri("/extensionless_precompressed")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(request).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);

    assert_eq!(res.headers()["content-type"], "application/octet-stream");
    assert_eq!(res.headers()["content-encoding"], "gzip");

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let mut decoder = GzDecoder::new(&body[..]);
    let mut decompressed = String::new();
    decoder.read_to_string(&mut decompressed).unwrap();

    let correct =
        fs::read_to_string(format!("{TEST_FILES_DIR}/extensionless_precompressed")).unwrap();
    assert_eq!(decompressed, correct);
}

#[async_test]
async fn missing_precompressed_without_extension_fallbacks_to_uncompressed() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let request = Request::builder()
        .uri("/extensionless_precompressed_missing")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(request).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);

    assert_eq!(res.headers()["content-type"], "application/octet-stream");
    assert!(res.headers().get("content-encoding").is_none());

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8(body.to_vec()).unwrap();

    let correct = fs::read_to_string(format!(
        "{TEST_FILES_DIR}/extensionless_precompressed_missing"
    ))
    .unwrap();
    assert_eq!(body, correct);
}

#[async_test]
async fn access_to_sub_dirs() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/monet/Cargo.toml")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/x-toml");

    let body = body_into_text(res.into_body()).await;

    let contents = std::fs::read_to_string("Cargo.toml").unwrap();
    assert_eq!(body, contents);
}

#[async_test]
async fn not_found() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/not-found")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());

    let body = body_into_text(res.into_body()).await;
    assert!(body.is_empty());
}

#[cfg(unix)]
#[async_test]
async fn not_found_when_not_a_directory() {
    let svc = ServeDir::new(TEST_FILES_DIR);

    // `index.html` is a file, and we are trying to request
    // it as a directory.
    let req = Request::builder()
        .uri("/index.html/some_file")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    // This should lead to a 404
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());

    let body = body_into_text(res.into_body()).await;
    assert!(body.is_empty());
}

#[async_test]
async fn not_found_precompressed() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let req = Request::builder()
        .uri("/not-found")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());

    let body = body_into_text(res.into_body()).await;
    assert!(body.is_empty());
}

#[async_test]
async fn fallbacks_to_different_precompressed_variant_if_not_found_for_head_request() {
    let svc = ServeDir::new(TEST_FILES_DIR)
        .precompressed_gzip()
        .precompressed_br();

    let req = Request::builder()
        .uri("/precompressed_br.txt")
        .header("Accept-Encoding", "gzip,br,deflate")
        .method(Method::HEAD)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-encoding"], "br");
    assert_eq!(res.headers()["content-length"], "15");

    assert!(res.into_body().frame().await.is_none());
}

#[async_test]
async fn fallbacks_to_different_precompressed_variant_if_not_found() {
    let svc = ServeDir::new(TEST_FILES_DIR)
        .precompressed_gzip()
        .precompressed_br();

    let req = Request::builder()
        .uri("/precompressed_br.txt")
        .header("Accept-Encoding", "gzip,br,deflate")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["content-type"], "text/plain");
    assert_eq!(res.headers()["content-encoding"], "br");

    let body = res.into_body().collect().await.unwrap().to_bytes();
    let mut decompressed = Vec::new();
    BrotliDecompress(&mut &body[..], &mut decompressed).unwrap();
    let decompressed = String::from_utf8(decompressed.to_vec()).unwrap();
    assert!(decompressed.starts_with(EXPECTED_CONTENT_PREFIX));
}

#[async_test]
async fn redirect_to_trailing_slash_on_dir() {
    let svc = ServeDir::new(".");

    let req = Request::builder().uri("/src").body(Body::empty()).unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::TEMPORARY_REDIRECT);

    let location = &res.headers()[http::header::LOCATION];
    assert_eq!(location, "/src/");
}

#[async_test]
async fn serve_directory_index_without_trailing_slash_redirect() {
    let svc = ServeDir::new(TEST_FILES_DIR).redirect_to_trailing_slash(false);

    let req = Request::builder().uri("/foo").body(Body::empty()).unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get(header::LOCATION).is_none());
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/html");
    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "<b>HTML!</b>\n");
}

#[async_test]
async fn no_trailing_slash_redirect_still_respects_disabled_directory_indexes() {
    let svc = ServeDir::new(TEST_FILES_DIR)
        .append_index_html_on_directories(false)
        .redirect_to_trailing_slash(false);

    let req = Request::builder().uri("/foo").body(Body::empty()).unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[async_test]
async fn empty_directory_without_index() {
    let svc = ServeDir::new(".").append_index_html_on_directories(false);

    let req = Request::new(Body::empty());
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());

    let body = body_into_text(res.into_body()).await;
    assert!(body.is_empty());
}

#[async_test]
async fn empty_directory_without_index_no_information_leak() {
    let svc = ServeDir::new(REPO_ROOT).append_index_html_on_directories(false);

    let req = Request::builder()
        .uri("/test-files")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());

    let body = body_into_text(res.into_body()).await;
    assert!(body.is_empty());
}

async fn body_into_text<B>(body: B) -> String
where
    B: HttpBody<Data = bytes::Bytes> + Unpin,
    B::Error: std::fmt::Debug,
{
    let bytes = to_bytes(body).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[async_test]
async fn access_cjk_percent_encoded_uri_path() {
    // percent encoding present of 你好世界.txt
    let cjk_filename_encoded = "%E4%BD%A0%E5%A5%BD%E4%B8%96%E7%95%8C.txt";

    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::builder()
        .uri(format!("/{}", cjk_filename_encoded))
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/plain");
}

#[async_test]
async fn access_space_percent_encoded_uri_path() {
    let encoded_filename = "filename%20with%20space.txt";

    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::builder()
        .uri(format!("/{}", encoded_filename))
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/plain");
}

#[async_test]
async fn read_partial_empty() {
    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::builder()
        .uri("/empty.txt")
        .header("Range", "bytes=0-")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert!(!res.headers().contains_key("content-length"));

    let body = to_bytes(res.into_body()).await.ok().unwrap();
    assert!(body.is_empty());
}

#[async_test]
async fn monet_a_suffix_range_on_an_empty_file_is_ignored() {
    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::builder()
        .uri("/empty.txt")
        .header("Range", "bytes=-5")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-length"], "0");
    assert!(!res.headers().contains_key("content-range"));
    assert!(to_bytes(res.into_body()).await.unwrap().is_empty());
}

#[async_test]
async fn read_partial_in_bounds() {
    let svc = ServeDir::new(REPO_ROOT);
    let bytes_start_incl = 9;
    let bytes_end_incl = 1023;

    let req = Request::builder()
        .uri("/README.md")
        .header(
            "Range",
            format!("bytes={}-{}", bytes_start_incl, bytes_end_incl),
        )
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    let file_contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        res.headers()["content-length"],
        (bytes_end_incl - bytes_start_incl + 1).to_string()
    );
    assert!(
        res.headers()["content-range"]
            .to_str()
            .unwrap()
            .starts_with(&format!(
                "bytes {}-{}/{}",
                bytes_start_incl,
                bytes_end_incl,
                file_contents.len()
            ))
    );
    assert_eq!(res.headers()["content-type"], "text/markdown");

    let body = to_bytes(res.into_body()).await.ok().unwrap();
    let source = Bytes::from(file_contents[bytes_start_incl..=bytes_end_incl].to_vec());
    assert_eq!(body, source);
}

async fn data_frames(mut body: Body) -> Vec<Bytes> {
    let mut frames = Vec::new();
    while let Some(frame) = body.frame().await {
        frames.push(frame.unwrap().into_data().unwrap());
    }
    frames
}

#[async_test]
async fn a_file_is_streamed_one_chunk_at_a_time() {
    let svc = ServeDir::new(REPO_ROOT).with_buf_chunk_size(1024);

    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    let contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(res.headers()["content-length"], contents.len().to_string());
    let frames = data_frames(res.into_body()).await;
    assert!(frames.len() > 1);
    assert!(frames.iter().all(|frame| frame.len() <= 1024));
    assert_eq!(frames.concat(), contents);
}

#[async_test]
async fn a_range_is_streamed_one_chunk_at_a_time_and_stops_at_its_end() {
    let svc = ServeDir::new(REPO_ROOT).with_buf_chunk_size(100);

    let req = Request::builder()
        .uri("/README.md")
        .header("Range", "bytes=9-1023")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    let frames = data_frames(res.into_body()).await;
    assert!(frames.len() > 1);
    assert!(frames.iter().all(|frame| frame.len() <= 100));
    let contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(frames.concat(), contents[9..=1023]);
}

#[async_test]
async fn read_partial_accepts_out_of_bounds_range() {
    let svc = ServeDir::new(REPO_ROOT);
    let bytes_start_incl = 0;
    let bytes_end_excl = 9999999;
    let requested_len = bytes_end_excl - bytes_start_incl;

    let req = Request::builder()
        .uri("/README.md")
        .header(
            "Range",
            format!("bytes={}-{}", bytes_start_incl, requested_len - 1),
        )
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    let file_contents = std::fs::read(README_PATH).unwrap();
    // Out of bounds range gives all bytes
    assert_eq!(
        res.headers()["content-range"],
        &format!(
            "bytes 0-{}/{}",
            file_contents.len() - 1,
            file_contents.len()
        )
    )
}

#[async_test]
async fn read_partial_errs_on_garbage_header() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header("Range", "bad_format")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    let file_contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(
        res.headers()["content-range"],
        &format!("bytes */{}", file_contents.len())
    );

    let body = body_into_text(res.into_body()).await;
    assert!(body.is_empty());
}

#[async_test]
async fn read_partial_errs_on_bad_range() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header("Range", "bytes=-1-15")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    let file_contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(
        res.headers()["content-range"],
        &format!("bytes */{}", file_contents.len())
    )
}

#[async_test]
async fn range_with_other_unit_is_ignored() {
    let file_contents = std::fs::read(README_PATH).unwrap();
    for range in ["items=0-5", "none=", "x=bytes=0-5"] {
        let svc = ServeDir::new(REPO_ROOT);
        let req = Request::builder()
            .uri("/README.md")
            .header("Range", range)
            .body(Body::empty())
            .unwrap();
        let res = svc.oneshot(req).await.unwrap();

        assert_eq!(res.status(), StatusCode::OK, "range: {range}");
        assert!(res.headers().get("content-range").is_none());
        assert_eq!(to_bytes(res.into_body()).await.unwrap(), file_contents);
    }
}

#[async_test]
async fn range_unit_is_case_insensitive() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header("Range", "Bytes=0-0")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    let file_contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(
        res.headers()["content-range"],
        &format!("bytes 0-0/{}", file_contents.len())
    );
}

#[async_test]
async fn monet_a_head_request_ignores_the_range_header() {
    let file_len = std::fs::read(README_PATH).unwrap().len();
    // A satisfiable range, one past the end of the file, and a malformed one.
    for range in ["bytes=0-15", "bytes=999999999-", "bytes=-1-15"] {
        let svc = ServeDir::new(REPO_ROOT);
        let req = Request::builder()
            .method(Method::HEAD)
            .uri("/README.md")
            .header("Range", range)
            .body(Body::empty())
            .unwrap();
        let res = svc.oneshot(req).await.unwrap();

        assert_eq!(res.status(), StatusCode::OK, "range: {range}");
        assert_eq!(res.headers()["content-length"], file_len.to_string());
        assert!(res.headers().get("content-range").is_none());
        assert!(to_bytes(res.into_body()).await.unwrap().is_empty());
    }
}

#[async_test]
async fn multipart_range_can_be_ignored() {
    let svc = ServeDir::new(REPO_ROOT).ignore_multi_range_requests(true);
    let req = Request::builder()
        .uri("/README.md")
        .header("Range", "bytes=0-0,2-2")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    let file_contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["content-length"],
        file_contents.len().to_string()
    );
    assert!(res.headers().get("content-range").is_none());
    assert_eq!(to_bytes(res.into_body()).await.unwrap(), file_contents);
}

#[async_test]
async fn multipart_range_ignore_is_consistent_for_head() {
    let svc = ServeDir::new(REPO_ROOT).ignore_multi_range_requests(true);
    let req = Request::builder()
        .method(Method::HEAD)
        .uri("/README.md")
        .header("Range", "bytes=0-0,2-2")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    let file_contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["content-length"],
        file_contents.len().to_string()
    );
    assert!(res.headers().get("content-range").is_none());
    assert!(to_bytes(res.into_body()).await.unwrap().is_empty());
}

#[async_test]
async fn multipart_range_ignore_applies_before_semantic_validation() {
    for range in ["bytes=0-2,1-3", "bytes=1-3,5-6"] {
        let svc = ServeDir::new(REPO_ROOT).ignore_multi_range_requests(true);
        let req = Request::builder()
            .uri("/README.md")
            .header("Range", range)
            .body(Body::empty())
            .unwrap();
        let res = svc.oneshot(req).await.unwrap();

        assert_eq!(res.status(), StatusCode::OK, "range: {range}");
        assert!(res.headers().get("content-range").is_none());
    }
}

#[async_test]
async fn multipart_range_ignore_keeps_other_range_errors() {
    for range in ["bad_format", "bytes=999999999-"] {
        let svc = ServeDir::new(REPO_ROOT).ignore_multi_range_requests(true);
        let req = Request::builder()
            .uri("/README.md")
            .header("Range", range)
            .body(Body::empty())
            .unwrap();
        let res = svc.oneshot(req).await.unwrap();

        assert_eq!(
            res.status(),
            StatusCode::RANGE_NOT_SATISFIABLE,
            "range: {range}"
        );
    }
}

#[async_test]
async fn monet_a_reversed_range_among_several_is_rejected_even_when_they_are_ignored() {
    let file_len = std::fs::read(README_PATH).unwrap().len();
    for ignore in [false, true] {
        let svc = ServeDir::new(REPO_ROOT).ignore_multi_range_requests(ignore);
        let req = Request::builder()
            .uri("/README.md")
            .header("Range", "bytes=3-1,5-6")
            .body(Body::empty())
            .unwrap();
        let res = svc.oneshot(req).await.unwrap();

        assert_eq!(
            res.status(),
            StatusCode::RANGE_NOT_SATISFIABLE,
            "ignore: {ignore}"
        );
        assert_eq!(
            res.headers()["content-range"],
            format!("bytes */{file_len}"),
            "ignore: {ignore}"
        );
    }
}

#[async_test]
async fn multipart_range_valid_returns_multipart_error_body() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header("Range", "bytes=0-0,2-2")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    let file_contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(
        res.headers()["content-range"],
        &format!("bytes */{}", file_contents.len())
    );
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());
    assert!(res.headers().get(header::CONTENT_ENCODING).is_none());

    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "Cannot serve multipart range requests");
}

#[async_test]
async fn range_error_does_not_keep_precompressed_representation_headers() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();
    let req = Request::builder()
        .uri("/precompressed.txt")
        .header(header::ACCEPT_ENCODING, "gzip")
        .header(header::RANGE, "bad_format")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());
    assert!(res.headers().get(header::CONTENT_ENCODING).is_none());
}

#[async_test]
async fn multipart_range_overlap_returns_multipart_error_body() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header("Range", "bytes=0-2,1-3")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    let file_contents = std::fs::read(README_PATH).unwrap();
    assert_eq!(
        res.headers()["content-range"],
        &format!("bytes */{}", file_contents.len())
    );

    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "Cannot serve multipart range requests");
}

#[async_test]
async fn accept_encoding_identity() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header("Accept-Encoding", "identity")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    // Identity encoding should not be included in the response headers
    assert!(res.headers().get("content-encoding").is_none());
}

#[async_test]
async fn last_modified() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let last_modified = res
        .headers()
        .get(header::LAST_MODIFIED)
        .expect("Missing last modified header!");

    // -- If-Modified-Since

    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_MODIFIED_SINCE, last_modified)
        .body(Body::empty())
        .unwrap();

    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    assert!(res.into_body().frame().await.is_none());

    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_MODIFIED_SINCE, "Fri, 09 Aug 1996 14:21:40 GMT")
        .body(Body::empty())
        .unwrap();

    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let readme_bytes = include_bytes!("../../../README.md");
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body.as_ref(), readme_bytes);

    // -- If-Unmodified-Since

    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_UNMODIFIED_SINCE, last_modified)
        .body(Body::empty())
        .unwrap();

    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body.as_ref(), readme_bytes);

    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_UNMODIFIED_SINCE, "Fri, 09 Aug 1996 14:21:40 GMT")
        .body(Body::empty())
        .unwrap();

    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED);
    assert!(res.into_body().frame().await.is_none());
}

#[async_test]
async fn with_fallback_svc() {
    async fn fallback(req: crate::Request) -> String {
        format!("from fallback {}", req.uri().path())
    }

    let svc = ServeDir::new(REPO_ROOT).fallback(fallback);

    let req = Request::builder()
        .uri("/doesnt-exist")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);

    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "from fallback /doesnt-exist");
}

#[async_test]
async fn with_fallback_serve_file() {
    let svc = ServeDir::new(REPO_ROOT).fallback(ServeFile::new(README_PATH));

    let req = Request::builder()
        .uri("/doesnt-exist")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/markdown");

    let body = body_into_text(res.into_body()).await;

    let contents = std::fs::read_to_string(README_PATH).unwrap();
    assert_eq!(body, contents);
}

#[async_test]
async fn method_not_allowed() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(res.headers()[ALLOW], "GET, HEAD");
}

#[async_test]
async fn method_not_allowed_does_not_call_the_fallback() {
    async fn fallback(_: crate::Request) -> &'static str {
        "from fallback"
    }

    let svc = ServeDir::new(REPO_ROOT).fallback(fallback);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(res.headers()[ALLOW], "GET, HEAD");
}

#[async_test]
async fn with_fallback_svc_and_not_append_index_html_on_directories() {
    async fn fallback(req: crate::Request) -> String {
        format!("from fallback {}", req.uri().path())
    }

    let svc = ServeDir::new(REPO_ROOT)
        .append_index_html_on_directories(false)
        .fallback(fallback);

    let req = Request::builder().uri("/").body(Body::empty()).unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);

    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "from fallback /");
}

// https://github.com/tower-rs/tower-http/issues/308
#[async_test]
async fn calls_fallback_on_invalid_paths() {
    async fn fallback(_: crate::Request) -> Response {
        let mut res = ().into_response();
        res.headers_mut()
            .insert("from-fallback", "1".parse().unwrap());
        res
    }

    let svc = ServeDir::new(REPO_ROOT).fallback(fallback);

    let req = Request::builder()
        .uri("/weird_%c3%28_path")
        .body(Body::empty())
        .unwrap();

    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["from-fallback"], "1");
}

// https://github.com/tower-rs/tower-http/issues/573
#[async_test]
async fn calls_fallback_on_invalid_filenames() {
    async fn fallback(_: crate::Request) -> Response {
        let mut res = ().into_response();
        res.headers_mut()
            .insert("from-fallback", "1".parse().unwrap());
        res
    }

    let svc = ServeDir::new(REPO_ROOT).fallback(fallback);

    let req = Request::builder()
        .uri("/invalid|path")
        .body(Body::empty())
        .unwrap();

    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["from-fallback"], "1");
}

#[async_test]
async fn calls_fallback_on_null() {
    async fn fallback(_: crate::Request) -> Response {
        let mut res = ().into_response();
        res.headers_mut()
            .insert("from-fallback", "1".parse().unwrap());
        res
    }

    let svc = ServeDir::new(REPO_ROOT).fallback(fallback);

    let req = Request::builder()
        .uri("/invalid-path%00")
        .body(Body::empty())
        .unwrap();

    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["from-fallback"], "1");
}

#[async_test]
async fn not_found_when_file_requested_with_trailing_slash() {
    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::builder()
        .uri("/index.html/")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());

    let body = body_into_text(res.into_body()).await;
    assert!(body.is_empty());
}

#[async_test]
async fn file_requested_with_trailing_slash_with_fallback() {
    async fn fallback(req: crate::Request) -> String {
        format!("from fallback {}", req.uri().path())
    }

    let svc = ServeDir::new(TEST_FILES_DIR).fallback(fallback);

    let req = Request::builder()
        .uri("/index.html/")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);

    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "from fallback /index.html/");
}

#[async_test]
async fn directory_with_trailing_slash_appends_index_html() {
    let svc = ServeDir::new(TEST_FILES_DIR).append_index_html_on_directories(true);
    let req = Request::builder().uri("/foo/").body(Body::empty()).unwrap();

    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/html");
    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "<b>HTML!</b>\n");
}

#[async_test]
async fn root_with_trailing_slash_serves_appends_index_html() {
    let svc = ServeDir::new(TEST_FILES_DIR).append_index_html_on_directories(true);
    let req = Request::builder().uri("/").body(Body::empty()).unwrap();

    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/html");
    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "<b>HTML!</b>\n");
}

// Regression test for the Windows directory-traversal fix in #204 (tracked by #251):
// a drive-letter prefix such as `C:` must not be served as an absolute path.
#[async_test]
async fn reject_windows_drive_prefixed_path() {
    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::builder()
        .uri("/C:/windows/win.ini")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "drive-prefixed path should be rejected, not served"
    );
}

// As above, but with the `:` percent-encoded (`%3A`) to confirm the drive prefix
// is still rejected *after* URL decoding.
#[async_test]
async fn reject_percent_encoded_windows_drive_prefixed_path() {
    let svc = ServeDir::new(TEST_FILES_DIR);

    let req = Request::builder()
        .uri("/anypath/c%3A/windows/win.ini")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "percent-encoded drive prefix should be rejected after decoding"
    );
}

// Regression test for https://github.com/tower-rs/tower-http/issues/664
// Accept-Encoding: identity should not cause extension stripping
#[async_test]
async fn identity_encoding_does_not_strip_extension() {
    let svc = ServeDir::new("../test-files");

    let req = Request::builder()
        .uri("/extensionless_precompressed.foobar")
        .header("Accept-Encoding", "identity")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[async_test]
async fn identity_encoding_does_not_strip_extension_head_request() {
    let svc = ServeDir::new("../test-files");

    let req = Request::builder()
        .uri("/extensionless_precompressed.foobar")
        .method(Method::HEAD)
        .header("Accept-Encoding", "identity")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[async_test]
async fn precompressed_response_includes_vary_header() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let req = Request::builder()
        .uri("/precompressed.txt")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["content-encoding"], "gzip");
    assert_eq!(res.headers()["vary"], "accept-encoding");
}

#[async_test]
async fn no_vary_header_without_precompressed_serving() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("vary").is_none());
}

#[async_test]
async fn vary_header_present_when_precompressed_configured_but_fallback_to_uncompressed() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let req = Request::builder()
        .uri("/precompressed.txt")
        .header("Accept-Encoding", "br")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert!(res.headers().get("content-encoding").is_none());
    assert_eq!(res.headers()["vary"], "accept-encoding");
}

#[async_test]
async fn vary_header_present_when_precompressed_configured_but_no_accept_encoding() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let req = Request::builder()
        .uri("/precompressed.txt")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert!(res.headers().get("content-encoding").is_none());
    assert_eq!(res.headers()["vary"], "accept-encoding");
}

#[async_test]
async fn precompressed_head_request_includes_vary_header() {
    let svc = ServeDir::new(TEST_FILES_DIR).precompressed_gzip();

    let req = Request::builder()
        .uri("/precompressed.txt")
        .method(Method::HEAD)
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.headers()["content-encoding"], "gzip");
    assert_eq!(res.headers()["vary"], "accept-encoding");
}

/// Sends a request for `/precompressed.txt`, then repeats it with the ETag it got back.
async fn not_modified_response(svc: impl Fn() -> ServeDir) -> Response {
    let request = |etag: Option<&header::HeaderValue>| {
        let mut req = Request::builder()
            .uri("/precompressed.txt")
            .header("Accept-Encoding", "gzip");
        if let Some(etag) = etag {
            req = req.header(header::IF_NONE_MATCH, etag);
        }
        req.body(Body::empty()).unwrap()
    };

    let res = svc().oneshot(request(None)).await.unwrap();
    let etag = res.headers()[header::ETAG].clone();
    let res = svc().oneshot(request(Some(&etag))).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    res
}

#[async_test]
async fn monet_a_304_for_a_precompressed_file_includes_vary() {
    let res = not_modified_response(|| ServeDir::new(TEST_FILES_DIR).precompressed_gzip()).await;
    assert_eq!(res.headers()["vary"], "accept-encoding");
}

#[async_test]
async fn monet_a_304_without_precompression_has_no_vary() {
    let res = not_modified_response(|| ServeDir::new(TEST_FILES_DIR)).await;
    assert!(res.headers().get("vary").is_none());
}

#[async_test]
async fn html_as_default_extension() {
    let svc = ServeDir::new(TEST_FILES_DIR).html_as_default_extension(true);

    let req = Request::builder().uri("/page").body(Body::empty()).unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/html");

    let body = body_into_text(res.into_body()).await;
    assert_eq!(body, "<b>page</b>\n");
}

#[async_test]
async fn html_as_default_extension_not_found() {
    let svc = ServeDir::new(TEST_FILES_DIR).html_as_default_extension(true);

    let req = Request::builder()
        .uri("/nonexistent")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[async_test]
async fn html_as_default_extension_does_not_apply_when_extension_present() {
    let svc = ServeDir::new(TEST_FILES_DIR).html_as_default_extension(true);

    // Request a file that exists with its extension; should serve normally
    let req = Request::builder()
        .uri("/precompressed.txt")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/plain");
}

#[async_test]
async fn etag_is_set_on_response() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    let etag = res
        .headers()
        .get(header::ETAG)
        .expect("Missing ETag header");
    let etag_str = etag.to_str().unwrap();
    // Strong ETag format: "<hex>-<hex>"
    assert!(etag_str.starts_with('"'));
    assert!(etag_str.ends_with('"'));
    assert!(!etag_str.starts_with("W/"));
    assert!(etag_str.contains('-'));
}

#[async_test]
async fn if_none_match_returns_304() {
    let svc = ServeDir::new(REPO_ROOT);

    // First request to get the ETag
    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let etag = res.headers().get(header::ETAG).unwrap().clone();
    let last_modified = res.headers().get(header::LAST_MODIFIED).unwrap().clone();

    // Second request with If-None-Match
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_NONE_MATCH, &etag)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    // RFC 9110 §15.4.5: 304 MUST include validator headers
    assert_eq!(res.headers().get(header::ETAG).unwrap(), &etag);
    assert_eq!(
        res.headers().get(header::LAST_MODIFIED).unwrap(),
        &last_modified
    );
    assert!(res.into_body().frame().await.is_none());
}

#[async_test]
async fn if_range_matching_validator_returns_range() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    let etag = res.headers().get(header::ETAG).unwrap().clone();
    let last_modified = res.headers().get(header::LAST_MODIFIED).unwrap().clone();

    for if_range in [etag, last_modified] {
        let svc = ServeDir::new(REPO_ROOT);
        let req = Request::builder()
            .uri("/README.md")
            .header(header::RANGE, "bytes=0-9")
            .header(header::IF_RANGE, &if_range)
            .body(Body::empty())
            .unwrap();
        let res = svc.oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT, "{if_range:?}");
        assert_eq!(res.headers()["content-length"], "10");
    }
}

#[async_test]
async fn if_range_not_matching_returns_full_file() {
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    let etag = res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let file_len = std::fs::read(README_PATH).unwrap().len();

    for if_range in [
        "\"stale\"".to_owned(),
        format!("W/{etag}"),
        "Thu, 01 Jan 1970 00:00:00 GMT".to_owned(),
    ] {
        let svc = ServeDir::new(REPO_ROOT);
        let req = Request::builder()
            .uri("/README.md")
            .header(header::RANGE, "bytes=0-9")
            .header(header::IF_RANGE, &if_range)
            .body(Body::empty())
            .unwrap();
        let res = svc.oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{if_range}");
        assert!(res.headers().get(header::CONTENT_RANGE).is_none());
        assert_eq!(res.headers()["content-length"], file_len.to_string());
    }
}

#[async_test]
async fn if_none_match_with_non_matching_etag_returns_200() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_NONE_MATCH, "\"not-a-real-etag\"")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[async_test]
async fn if_none_match_wildcard_returns_304() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_NONE_MATCH, "*")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
}

#[async_test]
async fn if_match_with_matching_etag_succeeds() {
    let svc = ServeDir::new(REPO_ROOT);

    // First request to get the ETag
    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let etag = res.headers().get(header::ETAG).unwrap().clone();

    // Second request with If-Match
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_MATCH, etag)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[async_test]
async fn if_match_with_non_matching_etag_returns_412() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_MATCH, "\"not-a-real-etag\"")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED);
}

#[async_test]
async fn if_none_match_takes_precedence_over_if_modified_since() {
    // Per RFC 9110 §13.2.2, If-None-Match takes precedence over If-Modified-Since
    let svc = ServeDir::new(REPO_ROOT);

    // First request to get the ETag
    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let etag = res.headers().get(header::ETAG).unwrap().clone();

    // Send both If-None-Match (matching) and If-Modified-Since (very old, would normally 200)
    // If-None-Match should win and return 304
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_NONE_MATCH, etag)
        .header(header::IF_MODIFIED_SINCE, "Fri, 09 Aug 1996 14:21:40 GMT")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
}

#[async_test]
async fn if_match_takes_precedence_over_if_unmodified_since() {
    // Per RFC 9110 §13.2.2, If-Match takes precedence over If-Unmodified-Since
    let svc = ServeDir::new(REPO_ROOT);

    // Send If-Match (non-matching, should 412) and If-Unmodified-Since (far future, would pass)
    // If-Match should win and return 412
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_MATCH, "\"not-a-real-etag\"")
        .header(header::IF_UNMODIFIED_SINCE, "Sun, 01 Jan 2100 00:00:00 GMT")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED);
}

#[async_test]
async fn if_none_match_weak_comparison() {
    // Weak comparison: W/"etag" should match "etag" for If-None-Match
    let svc = ServeDir::new(REPO_ROOT);

    // First request to get the ETag
    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let etag = res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();

    // Send with W/ prefix, should still match via weak comparison
    let svc = ServeDir::new(REPO_ROOT);
    let weak_etag = format!("W/{}", etag);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_NONE_MATCH, &weak_etag)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
}

#[async_test]
async fn if_match_strong_comparison_rejects_weak_etag() {
    // Strong comparison: W/"etag" should NOT match "etag" for If-Match
    let svc = ServeDir::new(REPO_ROOT);

    // First request to get the ETag
    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let etag = res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();

    // Send with W/ prefix for If-Match, should fail (strong comparison)
    let svc = ServeDir::new(REPO_ROOT);
    let weak_etag = format!("W/{}", etag);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_MATCH, &weak_etag)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::PRECONDITION_FAILED);
}

#[async_test]
async fn if_none_match_multiple_etags() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    let etag = res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();

    // One matching among several should still produce 304
    let svc = ServeDir::new(REPO_ROOT);
    let multi = format!("\"bogus\", {}, \"also-bogus\"", etag);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_NONE_MATCH, &multi)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
}

#[async_test]
async fn if_match_wildcard_succeeds() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_MATCH, "*")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[async_test]
async fn etag_on_head_request() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .method(Method::HEAD)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get(header::ETAG).is_some());
}

#[async_test]
async fn if_modified_since_304_includes_etag() {
    let svc = ServeDir::new(REPO_ROOT);

    let req = Request::builder()
        .uri("/README.md")
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    let last_modified = res.headers().get(header::LAST_MODIFIED).unwrap().clone();
    let etag = res.headers().get(header::ETAG).unwrap().clone();

    // Time-based 304 should also include ETag
    let svc = ServeDir::new(REPO_ROOT);
    let req = Request::builder()
        .uri("/README.md")
        .header(header::IF_MODIFIED_SINCE, &last_modified)
        .body(Body::empty())
        .unwrap();
    let res = svc.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(res.headers().get(header::ETAG).unwrap(), &etag);
    assert_eq!(
        res.headers().get(header::LAST_MODIFIED).unwrap(),
        &last_modified
    );
}

mod mounted {
    use http::{HeaderMap, Method, Request, StatusCode, header};

    use super::{TEST_FILES_DIR, async_test, body_into_text};
    use crate::{
        Response, Router, States,
        body::Body,
        get,
        request::Parts,
        serve_dir::{ServeDir, ServeFile},
    };

    const INDEX: &str = "<b>HTML!</b>\n";

    async fn send(router: &Router, states: &States, method: Method, uri: &str) -> Response {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        dispatch(router, states, req).await
    }

    async fn dispatch(router: &Router, states: &States, req: Request<Body>) -> Response {
        let (parts, body) = req.into_parts();
        let req = crate::Request {
            body,
            parts: Parts {
                method: parts.method,
                uri: parts.uri,
                version: parts.version,
                headers: parts.headers,
                extensions: Default::default(),
                hyper_extensions: parts.extensions,
                peer_addr: None,
                tls: false,
            },
        };
        router.dispatch(states, req).await
    }

    async fn get_text(router: &Router, uri: &str) -> (StatusCode, String) {
        let res = send(router, &States::new(), Method::GET, uri).await;
        (res.status(), body_into_text(res.into_body()).await)
    }

    fn location(headers: &HeaderMap) -> &str {
        headers[header::LOCATION].to_str().unwrap()
    }

    #[async_test]
    async fn files_are_served_under_the_prefix() {
        let router = Router::new().serve_dir("/static", ServeDir::new(TEST_FILES_DIR));

        assert_eq!(
            get_text(&router, "/static/foo/").await,
            (StatusCode::OK, INDEX.into())
        );
        assert_eq!(
            get_text(&router, "/static/precompressed.txt").await.0,
            StatusCode::OK
        );
        assert_eq!(
            get_text(&router, "/precompressed.txt").await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[async_test]
    async fn the_prefix_itself_redirects_and_serves_the_index() {
        let router = Router::new().serve_dir("/static", ServeDir::new(TEST_FILES_DIR));

        let res = send(&router, &States::new(), Method::GET, "/static").await;
        assert_eq!(res.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(location(res.headers()), "/static/");

        assert_eq!(
            get_text(&router, "/static/").await,
            (StatusCode::OK, INDEX.into())
        );
    }

    #[async_test]
    async fn a_redirect_keeps_the_full_path_and_query() {
        let router = Router::new().serve_dir("/static/", ServeDir::new(TEST_FILES_DIR));

        let res = send(
            &router,
            &States::new(),
            Method::GET,
            "/static/foo?key=value",
        )
        .await;
        assert_eq!(res.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(location(res.headers()), "/static/foo/?key=value");
    }

    #[async_test]
    async fn a_nested_serve_dir_uses_the_full_prefix() {
        let site = Router::new().serve_dir("/static", ServeDir::new(TEST_FILES_DIR));
        let router = Router::new().nest("/app", site);

        assert_eq!(
            get_text(&router, "/app/static/foo/").await,
            (StatusCode::OK, INDEX.into())
        );
        let res = send(&router, &States::new(), Method::GET, "/app/static/foo").await;
        assert_eq!(location(res.headers()), "/app/static/foo/");
    }

    #[async_test]
    async fn a_prefix_can_have_parameters() {
        let router = Router::new().serve_dir("/v/{version}", ServeDir::new(TEST_FILES_DIR));
        assert_eq!(
            get_text(&router, "/v/1/foo/").await,
            (StatusCode::OK, INDEX.into())
        );
    }

    #[async_test]
    async fn a_root_mount_in_a_nested_router_answers_with_and_without_a_slash() {
        for prefix in ["/app", "/app/"] {
            let site = Router::new().serve_dir("/", ServeDir::new(TEST_FILES_DIR));
            let router = Router::new().nest(prefix, site);

            let res = send(&router, &States::new(), Method::GET, "/app").await;
            assert_eq!(res.status(), StatusCode::TEMPORARY_REDIRECT);
            assert_eq!(location(res.headers()), "/app/");

            assert_eq!(
                get_text(&router, "/app/").await,
                (StatusCode::OK, INDEX.into())
            );
            assert_eq!(
                get_text(&router, "/app/foo/").await,
                (StatusCode::OK, INDEX.into())
            );
        }
    }

    #[async_test]
    async fn a_root_mount_survives_merging_and_nesting_twice() {
        let site = Router::new().serve_dir("/", ServeDir::new(TEST_FILES_DIR));
        let app = Router::new().merge(site);
        let router = Router::new().nest("/outer", Router::new().nest("/app", app));

        assert_eq!(
            get_text(&router, "/outer/app/").await,
            (StatusCode::OK, INDEX.into())
        );
    }

    #[async_test]
    async fn a_plain_root_route_in_a_nested_router_keeps_one_url() {
        let admin = Router::new().at("/", get(async |_req: crate::Request| "dashboard"));
        let router = Router::new().nest("/admin", admin);

        assert_eq!(get_text(&router, "/admin").await.0, StatusCode::OK);
        assert_eq!(get_text(&router, "/admin/").await.0, StatusCode::NOT_FOUND);
    }

    #[async_test]
    async fn middleware_runs_once_on_both_forms_of_a_nested_root_mount() {
        use std::cell::Cell;

        use crate::router::Next;

        struct Calls(Cell<u32>);

        async fn count(req: crate::Request, next: Next<'_>, calls: &Calls) -> Response {
            calls.0.set(calls.0.get() + 1);
            next.run(req).await
        }

        let site = Router::new()
            .serve_dir("/", ServeDir::new(TEST_FILES_DIR))
            .wrap(count);
        let router = Router::new().nest("/app", site).wrap(count);
        let states = States::new().add(Calls(Cell::new(0)));

        for uri in ["/app", "/app/"] {
            let before = states.get::<Calls>().unwrap().0.get();
            send(&router, &states, Method::GET, uri).await;
            assert_eq!(states.get::<Calls>().unwrap().0.get() - before, 2, "{uri}");
        }
    }

    #[async_test]
    async fn the_root_can_be_served_next_to_real_routes() {
        let router = Router::new()
            .at("/api", get(async |_req: crate::Request| "api"))
            .serve_dir("/", ServeDir::new(TEST_FILES_DIR));

        assert_eq!(get_text(&router, "/").await, (StatusCode::OK, INDEX.into()));
        assert_eq!(
            get_text(&router, "/foo/").await,
            (StatusCode::OK, INDEX.into())
        );
        assert_eq!(
            get_text(&router, "/api").await,
            (StatusCode::OK, "api".into())
        );
    }

    #[async_test]
    async fn traversal_out_of_the_mount_is_rejected() {
        let router = Router::new().serve_dir("/static", ServeDir::new(TEST_FILES_DIR));
        assert_eq!(
            get_text(&router, "/static/%2e%2e/monet/Cargo.toml").await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[async_test]
    async fn the_router_handles_methods() {
        let router = Router::new().serve_dir("/static", ServeDir::new(TEST_FILES_DIR));

        let res = send(&router, &States::new(), Method::POST, "/static/foo/").await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(res.headers()[header::ALLOW], "GET, HEAD");

        let res = send(&router, &States::new(), Method::HEAD, "/static/foo/").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_LENGTH], "13");
        assert!(body_into_text(res.into_body()).await.is_empty());
    }

    #[async_test]
    async fn a_missing_file_does_not_reach_the_router_fallback() {
        let router = Router::new()
            .serve_dir("/static", ServeDir::new(TEST_FILES_DIR))
            .fallback(async |_req: crate::Request| "router fallback");

        assert_eq!(
            get_text(&router, "/static/missing.txt").await,
            (StatusCode::NOT_FOUND, String::new())
        );
        assert_eq!(
            get_text(&router, "/elsewhere").await,
            (StatusCode::OK, "router fallback".into())
        );
    }

    #[async_test]
    async fn a_serve_file_fallback_serves_a_default_file() {
        let index = format!("{TEST_FILES_DIR}/index.html");
        let router = Router::new().serve_dir(
            "/app",
            ServeDir::new(TEST_FILES_DIR).fallback(ServeFile::new(index)),
        );

        assert_eq!(
            get_text(&router, "/app/some/client/route").await,
            (StatusCode::OK, INDEX.into())
        );
    }

    #[async_test]
    async fn a_fallback_can_borrow_states() {
        struct Greeting(&'static str);

        async fn fallback(req: crate::Request, greeting: &Greeting) -> String {
            format!("{} {}", greeting.0, req.uri().path())
        }

        let router =
            Router::new().serve_dir("/static", ServeDir::new(TEST_FILES_DIR).fallback(fallback));
        let states = States::new().add(Greeting("missing"));

        let res = send(&router, &states, Method::GET, "/static/nope.txt").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_into_text(res.into_body()).await,
            "missing /static/nope.txt"
        );
    }

    #[async_test]
    async fn redirects_and_conditional_responses_do_not_call_the_fallback() {
        let router = Router::new().serve_dir(
            "/static",
            ServeDir::new(TEST_FILES_DIR).fallback(async |_req: crate::Request| "fallback"),
        );

        let res = send(&router, &States::new(), Method::GET, "/static/foo").await;
        assert_eq!(res.status(), StatusCode::TEMPORARY_REDIRECT);

        let res = send(&router, &States::new(), Method::GET, "/static/foo/").await;
        let etag = res.headers()[header::ETAG].clone();

        let req = Request::builder()
            .uri("/static/foo/")
            .header(header::IF_NONE_MATCH, etag)
            .body(Body::empty())
            .unwrap();
        let res = dispatch(&router, &States::new(), req).await;
        assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    }
}
