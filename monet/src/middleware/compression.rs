use std::{
    io::{self, Write},
    pin::Pin,
    task::{Context, Poll, ready},
};

use bytes::Bytes;
use flate2::write::{GzEncoder, ZlibEncoder};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use http_body::{Body as _, Frame};

use crate::{
    Middleware, Next, Request, Response, ResponseFut, body::Body, error::BodyError, state::States,
};

/// Compresses the responses of the routes it wraps, with the best encoding that the client
/// accepts in `Accept-Encoding`: Brotli, Zstandard, gzip or deflate, in that order when the
/// client likes them equally.
///
/// It compresses text, JSON, JavaScript, XML, SVG and WebAssembly, and leaves other types alone,
/// because images, videos and archives are compressed already. It also leaves alone a response
/// that is already encoded, such as a precompressed file from [`ServeDir`](crate::ServeDir), a
/// partial response to a `Range` request, a response with `Cache-Control: no-transform`, and a
/// body known to be smaller than [`min_size`](Self::min_size).
///
/// A streaming body, such as a [server-sent event](crate::sse) stream, is compressed chunk by
/// chunk, and each chunk is sent as soon as it's compressed.
///
/// ```
/// use monet::{Request, Router, get, middleware::compression::Compression};
///
/// async fn report(_req: Request) -> String {
///     "a long report ".repeat(1000)
/// }
///
/// let router = Router::new().at("/report", get(report)).wrap(Compression::new());
/// ```
#[derive(Clone, Debug)]
pub struct Compression {
    min_size: u64,
}

impl Default for Compression {
    fn default() -> Self {
        Self { min_size: 1024 }
    }
}

impl Compression {
    pub fn new() -> Self {
        Self::default()
    }

    /// Leaves a body alone when it's known to be smaller than `bytes`, because compressing a
    /// small body saves little and costs time. It is 1024 bytes by default.
    pub fn min_size(mut self, bytes: u64) -> Self {
        self.min_size = bytes;
        self
    }

    fn applies_to(&self, resp: &Response) -> bool {
        let status = resp.status();
        let headers = resp.headers();
        let size = resp.body().size_hint();
        !(status.is_informational()
            || status == StatusCode::NO_CONTENT
            || status == StatusCode::NOT_MODIFIED
            || status == StatusCode::PARTIAL_CONTENT
            || headers.contains_key(header::CONTENT_ENCODING)
            || headers.contains_key(header::CONTENT_RANGE)
            || has_no_transform(headers)
            || size.exact().is_some_and(|size| size < self.min_size))
            && headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(compressible)
    }
}

impl Middleware for Compression {
    fn transform<'a>(
        &'a self,
        _states: &'a States,
        req: Request,
        next: Next<'a>,
    ) -> ResponseFut<'a> {
        Box::pin(async move {
            let encoding = Encoding::negotiate(req.headers());
            let if_none_match = req.headers().get(header::IF_NONE_MATCH).cloned();
            let mut resp = next.run(req).await;
            if resp.status() == StatusCode::NOT_MODIFIED
                && let Some(if_none_match) = if_none_match
            {
                weaken_etag_of_304(resp.headers_mut(), &if_none_match);
            }
            if !self.applies_to(&resp) {
                return resp;
            }
            // The response depends on `Accept-Encoding`, even when it goes out uncompressed.
            if !varies_on_accept_encoding(resp.headers()) {
                resp.headers_mut()
                    .append(header::VARY, HeaderValue::from_static("accept-encoding"));
            }
            let Some(encoding) = encoding else {
                return resp;
            };
            let encoder = match Encoder::new(encoding) {
                Ok(encoder) => encoder,
                Err(_) => return resp,
            };

            let (mut parts, body) = resp.into_parts();
            let headers = &mut parts.headers;
            headers.insert(
                header::CONTENT_ENCODING,
                HeaderValue::from_static(encoding.name()),
            );
            headers.remove(header::CONTENT_LENGTH);
            // A range of the compressed body isn't a range of the file, so stop offering ranges.
            headers.remove(header::ACCEPT_RANGES);
            weaken_etag(headers);

            let body = CompressBody {
                inner: body,
                encoder: Some(encoder),
                trailers: None,
            };
            Response::from_parts(parts, Body::new(body))
        })
    }
}

fn has_no_transform(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|directive| directive.trim().eq_ignore_ascii_case("no-transform"))
}

fn compressible(content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or("").trim();
    let Some((kind, subtype)) = essence.split_once('/') else {
        return false;
    };
    let (kind, subtype) = (kind.to_ascii_lowercase(), subtype.to_ascii_lowercase());
    match kind.as_str() {
        "text" => true,
        "application" => {
            matches!(subtype.as_str(), "json" | "javascript" | "xml" | "wasm")
                || subtype.ends_with("+json")
                || subtype.ends_with("+xml")
        }
        "image" => subtype == "svg+xml",
        _ => false,
    }
}

/// The compressed body is a different representation from the uncompressed one, so a strong
/// `ETag`, which promises the same bytes, becomes weak.
fn weaken_etag(headers: &mut HeaderMap) {
    if let Some(weak) = headers.get(header::ETAG).and_then(weak_form) {
        headers.insert(header::ETAG, weak);
    }
}

/// `W/"tag"` for a strong `"tag"`, or `None` for a tag that is weak already.
fn weak_form(etag: &HeaderValue) -> Option<HeaderValue> {
    if !etag.as_bytes().starts_with(b"\"") {
        return None;
    }
    let mut weak = b"W/".to_vec();
    weak.extend_from_slice(etag.as_bytes());
    HeaderValue::from_bytes(&weak).ok()
}

/// A `304` stands for the response that the client already holds, and must carry the same
/// `ETag`. When the client's `If-None-Match` shows that it holds the compressed copy, under the
/// weak form of the tag, the `304` gets the weak form too. With the strong one, a cache wouldn't
/// treat the `304` as an update of its copy.
fn weaken_etag_of_304(headers: &mut HeaderMap, if_none_match: &HeaderValue) {
    let Some(weak) = headers.get(header::ETAG).and_then(weak_form) else {
        return;
    };
    // Tags are quoted and can't contain quotes, so a match can't start inside another tag.
    let held = if_none_match.as_bytes();
    if held.windows(weak.len()).any(|tag| tag == weak.as_bytes()) {
        headers.insert(header::ETAG, weak);
    }
}

fn varies_on_accept_encoding(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|name| name == "*" || name.eq_ignore_ascii_case("accept-encoding"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Brotli,
    Zstd,
    Gzip,
    Deflate,
}

impl Encoding {
    /// The server's order of preference, when the client likes several equally.
    const ALL: [Encoding; 4] = [Self::Brotli, Self::Zstd, Self::Gzip, Self::Deflate];

    fn name(self) -> &'static str {
        match self {
            Self::Brotli => "br",
            Self::Zstd => "zstd",
            Self::Gzip => "gzip",
            Self::Deflate => "deflate",
        }
    }

    /// The encoding with the highest weight in `Accept-Encoding`. An encoding that isn't listed
    /// gets the weight of `*`, or none, and a weight of `0` refuses it.
    fn negotiate(headers: &HeaderMap) -> Option<Encoding> {
        let mut weights: Vec<(String, f32)> = Vec::new();
        for value in headers.get_all(header::ACCEPT_ENCODING) {
            let Ok(value) = value.to_str() else {
                continue;
            };
            for item in value.split(',') {
                let mut params = item.split(';');
                let name = params.next().unwrap_or("").trim().to_ascii_lowercase();
                let weight = params
                    .filter_map(|param| param.trim().strip_prefix("q="))
                    .find_map(|q| q.trim().parse::<f32>().ok())
                    .unwrap_or(1.0);
                if !name.is_empty() {
                    weights.push((name, weight));
                }
            }
        }
        let weight_of = |name: &str| {
            weights
                .iter()
                .find(|(listed, _)| listed == name)
                .or_else(|| weights.iter().find(|(listed, _)| listed == "*"))
                .map_or(0.0, |(_, weight)| *weight)
        };

        let mut best: Option<(Encoding, f32)> = None;
        for encoding in Self::ALL {
            let weight = weight_of(encoding.name());
            if weight > 0.0 && best.is_none_or(|(_, best)| weight > best) {
                best = Some((encoding, weight));
            }
        }
        best.map(|(encoding, _)| encoding)
    }
}

/// Compresses into a buffer, which is taken after each chunk.
enum Encoder {
    Brotli(Box<brotli::CompressorWriter<Vec<u8>>>),
    Zstd(zstd::stream::write::Encoder<'static, Vec<u8>>),
    Gzip(GzEncoder<Vec<u8>>),
    Deflate(ZlibEncoder<Vec<u8>>),
}

impl Encoder {
    /// Levels that compress well at a speed that suits compressing on every request.
    fn new(encoding: Encoding) -> io::Result<Self> {
        let level = flate2::Compression::new(6);
        Ok(match encoding {
            Encoding::Brotli => Self::Brotli(Box::new(brotli::CompressorWriter::new(
                Vec::new(),
                4096,
                4,
                22,
            ))),
            Encoding::Zstd => Self::Zstd(zstd::stream::write::Encoder::new(Vec::new(), 3)?),
            Encoding::Gzip => Self::Gzip(GzEncoder::new(Vec::new(), level)),
            Encoding::Deflate => Self::Deflate(ZlibEncoder::new(Vec::new(), level)),
        })
    }

    /// Compresses `data` and flushes, so that the client can decode everything sent so far.
    fn compress(&mut self, data: &[u8]) -> io::Result<Bytes> {
        let writer: &mut dyn Write = match self {
            Self::Brotli(e) => &mut **e,
            Self::Zstd(e) => e,
            Self::Gzip(e) => e,
            Self::Deflate(e) => e,
        };
        writer.write_all(data)?;
        writer.flush()?;
        let output = match self {
            Self::Brotli(e) => e.get_mut(),
            Self::Zstd(e) => e.get_mut(),
            Self::Gzip(e) => e.get_mut(),
            Self::Deflate(e) => e.get_mut(),
        };
        Ok(Bytes::from(std::mem::take(output)))
    }

    fn finish(self) -> io::Result<Bytes> {
        let output = match self {
            Self::Brotli(e) => e.into_inner(),
            Self::Zstd(e) => e.finish()?,
            Self::Gzip(e) => e.finish()?,
            Self::Deflate(e) => e.finish()?,
        };
        Ok(Bytes::from(output))
    }
}

struct CompressBody {
    inner: Body,
    /// `None` once the compressed stream is finished.
    encoder: Option<Encoder>,
    /// Trailers that came after the data, sent once the compressed stream is finished.
    trailers: Option<Frame<Bytes>>,
}

impl http_body::Body for CompressBody {
    type Data = Bytes;
    type Error = BodyError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BodyError>>> {
        let this = self.get_mut();
        loop {
            let Some(encoder) = &mut this.encoder else {
                return Poll::Ready(this.trailers.take().map(Ok));
            };
            let output = match ready!(Pin::new(&mut this.inner).poll_frame(cx)) {
                Some(Err(err)) => return Poll::Ready(Some(Err(err))),
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(data) => encoder.compress(&data),
                    Err(trailers) => {
                        this.trailers = Some(trailers);
                        this.encoder.take().expect(crate::NEVER_FAIL).finish()
                    }
                },
                None => this.encoder.take().expect(crate::NEVER_FAIL).finish(),
            };
            match output {
                Ok(output) if output.is_empty() => continue,
                Ok(output) => return Poll::Ready(Some(Ok(Frame::data(output)))),
                Err(err) => return Poll::Ready(Some(Err(BodyError::new(err)))),
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.encoder.is_none() && self.trailers.is_none()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use futures_util::stream;
    use http::{HeaderMap, Method, StatusCode, header};
    use http_body_util::BodyExt;

    use super::{Compression, Encoding};
    use crate::{
        Request, Response, Router, States,
        body::Body,
        get,
        request::{Extensions, Parts},
        response::IntoResponse,
        runtime,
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

    fn router() -> Router {
        Router::new()
            .at("/long", get(long_text))
            .at("/short", get(short_text))
            .at("/png", get(png))
            .at("/tagged", get(tagged))
            .at("/no-transform", get(no_transform))
            .at("/streamed", get(streamed))
            .at("/varied", get(varied))
            .at("/not-modified", get(not_modified))
            .wrap(Compression::new())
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
        let mut headers = HeaderMap::new();
        for (name, value) in request_headers {
            headers.insert(
                http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        let req = Request::from_parts(
            Parts {
                method: Method::GET,
                uri: path.parse().unwrap(),
                version: http::Version::HTTP_11,
                headers,
                extensions: Extensions::default(),
                hyper_extensions: Default::default(),
                peer_addr: None,
                tls: false,
            },
            Body::empty(),
        );
        runtime::block_on(router().dispatch(&States::new(), req))
    }

    fn body(resp: Response) -> Vec<u8> {
        runtime::block_on(resp.into_body().collect())
            .unwrap()
            .to_bytes()
            .to_vec()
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
            let mut headers = HeaderMap::new();
            headers.insert(header::ACCEPT_ENCODING, accept.parse().unwrap());
            Encoding::negotiate(&headers)
        };
        assert_eq!(pick("gzip, deflate, br, zstd"), Some(Encoding::Brotli));
        assert_eq!(pick("gzip;q=1.0, br;q=0.5"), Some(Encoding::Gzip));
        assert_eq!(pick("br;q=0, *"), Some(Encoding::Zstd));
        assert_eq!(pick("*;q=0, deflate"), Some(Encoding::Deflate));
        assert_eq!(pick("identity"), None);
        assert_eq!(pick("GZIP"), Some(Encoding::Gzip));
        assert_eq!(Encoding::negotiate(&HeaderMap::new()), None);
    }

    #[test]
    fn a_response_that_isnt_compressed_still_varies_on_accept_encoding() {
        let resp = send("/long", None);
        assert!(!resp.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(resp.headers()[header::VARY], "accept-encoding");
        assert_eq!(body(resp), text().as_bytes());
    }

    #[test]
    fn small_bodies_binary_types_and_no_transform_are_left_alone() {
        for path in ["/short", "/png", "/no-transform"] {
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
        let first = runtime::block_on(body.frame()).unwrap().unwrap();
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
}
