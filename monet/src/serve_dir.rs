mod backend;
pub(crate) mod content_encoding;
pub(crate) mod headers;
pub(crate) mod open_file;
mod serve_file;
#[cfg(all(test, feature = "tokio-rt"))]
mod tests;

use std::{
    path::{Component, Path, PathBuf},
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
};

use bytes::Bytes;
use futures_core::Stream;
use http::{
    HeaderValue, Method, StatusCode,
    header::{self},
};
use percent_encoding::percent_decode;
use pin_project_lite::pin_project;
use tokio::io::{AsyncRead, AsyncReadExt, Take};
use tokio_util::io::ReaderStream;

pub use self::serve_file::ServeFile;
use crate::{
    Handler, IntoResponse, NEVER_FAIL, Request, Response, ResponseFuture,
    body::Body,
    handler::IntoHandler,
    router::{method_not_allowed, url::MatchedNestedPath},
    serve_dir::{
        backend::TokioBackend,
        content_encoding::{Encoding, PrecompressedVariants, encodings},
        open_file::{FileOpened, FileRequestExtent, OpenFileOutput, RangeError},
    },
    state::States,
};

const DEFAULT_CAPACITY: usize = 65536;

#[derive(Clone, Debug)]
pub struct ServeDir<B = TokioBackend> {
    base: PathBuf,
    mounted: bool,
    fallback: Option<Rc<dyn Handler>>,
    buf_chunk_size: usize,
    ignore_multi_range_requests: bool,
    precompressed_variants: Option<PrecompressedVariants>,
    // This is used to specialize implementation for single files
    variant: ServeVariant,
    backend: B,
}

#[derive(Clone, Debug)]
enum ServeVariant {
    Directory {
        append_index_html_on_directories: bool,
        redirect_to_trailing_slash: bool,
        html_as_default_extension: bool,
    },
    SingleFile {
        mime: HeaderValue,
    },
}

impl ServeVariant {
    fn build_and_validate_path(&self, base_path: &Path, requested_path: &str) -> Option<PathBuf> {
        match self {
            ServeVariant::Directory {
                append_index_html_on_directories: _,
                redirect_to_trailing_slash: _,
                html_as_default_extension: _,
            } => {
                let path = requested_path.trim_start_matches('/');

                let path_decoded = percent_decode(path.as_ref()).decode_utf8().ok()?;
                let path_decoded = Path::new(&*path_decoded);

                let mut path_to_file = base_path.to_path_buf();
                for component in path_decoded.components() {
                    match component {
                        Component::Normal(comp) => {
                            // protect against paths like `/foo/c:/bar/baz` (#204)
                            if Path::new(&comp)
                                .components()
                                .all(|c| matches!(c, Component::Normal(_)))
                            {
                                path_to_file.push(comp)
                            } else {
                                return None;
                            }
                        }
                        Component::CurDir => {}
                        Component::Prefix(_) | Component::RootDir | Component::ParentDir => {
                            return None;
                        }
                    }
                }
                Some(path_to_file)
            }
            ServeVariant::SingleFile { mime: _ } => Some(base_path.to_path_buf()),
        }
    }
}

impl ServeDir {
    /// Create a new [`ServeDir`].
    pub fn new<P>(path: P) -> Self
    where
        P: AsRef<Path>,
    {
        let mut base = PathBuf::from(".");
        base.push(path.as_ref());

        Self {
            base,
            mounted: false,
            fallback: None,
            buf_chunk_size: DEFAULT_CAPACITY,
            ignore_multi_range_requests: false,
            precompressed_variants: None,
            variant: ServeVariant::Directory {
                append_index_html_on_directories: true,
                redirect_to_trailing_slash: true,
                html_as_default_extension: false,
            },
            backend: TokioBackend,
        }
    }

    pub(crate) fn new_single_file<P>(path: P, mime: HeaderValue) -> Self
    where
        P: AsRef<Path>,
    {
        Self {
            base: path.as_ref().to_owned(),
            mounted: false,
            fallback: None,
            buf_chunk_size: DEFAULT_CAPACITY,
            ignore_multi_range_requests: false,
            precompressed_variants: None,
            variant: ServeVariant::SingleFile { mime },
            backend: TokioBackend,
        }
    }

    pub(crate) fn mounted(mut self) -> Self {
        self.mounted = true;
        self
    }

    pub fn fallback<M>(mut self, handler: impl IntoHandler<M>) -> Self {
        self.fallback = Some(Rc::new(handler.into_handler()));
        self
    }

    pub fn precompressed_gzip(mut self) -> Self {
        self.precompressed_variants
            .get_or_insert(Default::default())
            .gzip = true;
        self
    }

    pub fn precompressed_br(mut self) -> Self {
        self.precompressed_variants
            .get_or_insert(Default::default())
            .br = true;
        self
    }

    pub fn precompressed_deflate(mut self) -> Self {
        self.precompressed_variants
            .get_or_insert(Default::default())
            .deflate = true;
        self
    }

    pub fn precompressed_zstd(mut self) -> Self {
        self.precompressed_variants
            .get_or_insert(Default::default())
            .zstd = true;
        self
    }

    /// Configure whether syntactically valid multi-range requests should be ignored.
    ///
    /// When enabled, a request containing multiple byte ranges is served as a normal full
    /// response with status `200 OK`, as if the `Range` header were absent. This check happens
    /// before semantic range validation, so overlapping, reversed, or otherwise unsatisfiable
    /// multi-range requests are also ignored. Malformed range headers and unsatisfiable
    /// single-range requests still result in `416 Range Not Satisfiable`.
    ///
    /// Defaults to `false`.
    pub fn ignore_multi_range_requests(mut self, ignore: bool) -> Self {
        self.ignore_multi_range_requests = ignore;
        self
    }

    /// If the requested path is a directory append `index.html`.
    ///
    /// This is useful for static sites.
    ///
    /// Defaults to `true`.
    pub fn append_index_html_on_directories(mut self, append: bool) -> Self {
        match &mut self.variant {
            ServeVariant::Directory {
                append_index_html_on_directories,
                ..
            } => {
                *append_index_html_on_directories = append;
                self
            }
            ServeVariant::SingleFile { mime: _ } => self,
        }
    }

    /// Whether to redirect directory requests without a trailing slash.
    ///
    /// When enabled, a request to `/dir` redirects to `/dir/`. When disabled,
    /// `/dir/index.html` is served directly at `/dir` if
    /// [`append_index_html_on_directories`](Self::append_index_html_on_directories) is enabled.
    ///
    /// Defaults to `true`.
    pub fn redirect_to_trailing_slash(mut self, redirect: bool) -> Self {
        match &mut self.variant {
            ServeVariant::Directory {
                redirect_to_trailing_slash,
                ..
            } => {
                *redirect_to_trailing_slash = redirect;
                self
            }
            ServeVariant::SingleFile { mime: _ } => self,
        }
    }

    /// If the requested path doesn't specify a file extension, append `.html`.
    ///
    /// Defaults to `false`.
    pub fn html_as_default_extension(mut self, append: bool) -> Self {
        match &mut self.variant {
            ServeVariant::Directory {
                html_as_default_extension,
                ..
            } => {
                *html_as_default_extension = append;
                self
            }
            ServeVariant::SingleFile { mime: _ } => self,
        }
    }

    /// Set a specific read buffer chunk size.
    ///
    /// The default capacity is 64kb.
    pub fn with_buf_chunk_size(mut self, chunk_size: usize) -> Self {
        self.buf_chunk_size = chunk_size;
        self
    }
}

impl Handler for ServeDir {
    fn call<'a>(&'a self, states: &'a States, req: Request) -> ResponseFuture<'a> {
        Box::pin(async move {
            if ![Method::GET, Method::HEAD].contains(req.method()) {
                return method_not_allowed(HeaderValue::from_static("GET, HEAD"));
            }

            let requested_path = if self.mounted {
                req.ext::<MatchedNestedPath>().map_or("", |tail| &tail.0)
            } else {
                req.uri().path()
            };

            let Some(path_to_file) = self
                .variant
                .build_and_validate_path(&self.base, requested_path)
            else {
                return self.call_fallback(states, req).await;
            };

            let buf_chunk_size = self.buf_chunk_size;
            let ignore_multi_range_requests = self.ignore_multi_range_requests;
            let range_header = req
                .headers()
                .get(header::RANGE)
                .and_then(|value| value.to_str().ok())
                .map(|s| s.to_owned());

            let precompression_configured = self.precompressed_variants.is_some();
            let negotiated_encodings: Vec<_> = encodings(
                req.headers(),
                self.precompressed_variants.unwrap_or_default(),
            )
            .collect();

            let open_file_output = open_file::open_file(open_file::OpenFileRequest {
                variant: self.variant.clone(),
                path_to_file,
                req: &req,
                negotiated_encodings,
                range_header,
                buf_chunk_size,
                ignore_multi_range_requests,
                precompression_configured,
                backend: self.backend.clone(),
            })
            .await;

            match open_file_output {
                Ok(OpenFileOutput::FileOpened(file_output)) => build_response(*file_output).await,

                Ok(OpenFileOutput::Redirect { location }) => {
                    let mut resp = StatusCode::TEMPORARY_REDIRECT.into_response();
                    resp.headers_mut().insert(http::header::LOCATION, location);
                    resp
                }

                Ok(OpenFileOutput::FileNotFound | OpenFileOutput::InvalidFilename) => {
                    self.call_fallback(states, req).await
                }

                Ok(OpenFileOutput::PreconditionFailed) => {
                    StatusCode::PRECONDITION_FAILED.into_response()
                }

                Ok(OpenFileOutput::NotModified {
                    etag,
                    last_modified,
                }) => {
                    let mut resp = StatusCode::NOT_MODIFIED.into_response();
                    if let Some(etag) = etag {
                        resp.headers_mut()
                            .insert(header::ETAG, etag.into_header_value());
                    }
                    if let Some(last_modified) = last_modified {
                        resp.headers_mut().insert(
                            header::LAST_MODIFIED,
                            HeaderValue::from_str(&last_modified.0.to_string()).expect(NEVER_FAIL),
                        );
                    }
                    resp
                }

                Ok(OpenFileOutput::InvalidRedirectUri) => {
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                }

                Err(err) if should_return_not_found(&err) => self.call_fallback(states, req).await,

                Err(err) => {
                    #[cfg(feature = "tracing")]
                    tracing::error!(error = %err, "Failed to read file");
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                }
            }
        })
    }
}

impl ServeDir {
    async fn call_fallback(&self, states: &States, req: Request) -> Response {
        match &self.fallback {
            Some(fallback) => fallback.call(states, req).await,
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
}

fn should_return_not_found(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    // `ENOTDIR` means a path component that should be a directory is a file,
    // and `ENAMETOOLONG` means a path component exceeds the filesystem limit.
    // Neither can refer to a resource that can be served.
    // When `io_error_more` lands, this can be changed
    // to checking for `io::ErrorKind::NotADirectory` and
    // `io::ErrorKind::InvalidFilename`.
    // https://github.com/rust-lang/rust/issues/86442
    let error_is_invalid_path =
        matches!(err.raw_os_error(), Some(libc::ENOTDIR | libc::ENAMETOOLONG));
    #[cfg(not(unix))]
    let error_is_invalid_path = false;

    matches!(
        err.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
    ) || error_is_invalid_path
}

async fn build_response(output: FileOpened) -> Response {
    let (maybe_reader, size) = match output.extent {
        FileRequestExtent::Full(reader, size) => (Some(reader), size),
        FileRequestExtent::Head(size) => (None, size),
    };

    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, output.mime_header_value)
        .header(header::ACCEPT_RANGES, "bytes");

    if let Some(encoding) = output
        .maybe_encoding
        .filter(|encoding| *encoding != Encoding::Identity)
    {
        builder = builder.header(header::CONTENT_ENCODING, encoding.into_header_value());
    }

    // Per RFC 9110 §12.5.3, Vary must be sent when the response could differ
    // based on Accept-Encoding, even if this particular response is uncompressed.
    if output.precompression_configured {
        builder = builder.header(header::VARY, "accept-encoding");
    }

    if let Some(last_modified) = output.last_modified {
        builder = builder.header(header::LAST_MODIFIED, last_modified.0.to_string());
    }

    if let Some(etag) = output.etag {
        builder = builder.header(header::ETAG, etag.into_header_value());
    }

    match output.maybe_range {
        Some(Ok(range)) => {
            let body: Body = if let Some(reader) = maybe_reader {
                let range_size = range.end() - range.start() + 1;
                let mut buffer: Vec<u8> = Vec::with_capacity(range_size as usize);
                if reader
                    .take(range_size)
                    .read_to_end(&mut buffer)
                    .await
                    .is_err()
                {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                Body::new(http_body_util::Full::from(buffer))
            } else {
                Body::empty()
            };

            let content_length = if size == 0 {
                0
            } else {
                range.end() - range.start() + 1
            };

            builder
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {}-{}/{}", range.start(), range.end(), size),
                )
                .header(header::CONTENT_LENGTH, content_length)
                .status(StatusCode::PARTIAL_CONTENT)
                .body(body)
                .expect(NEVER_FAIL)
        }
        Some(Err(RangeError::MultipleRangesNotSupported)) => {
            builder = builder.header(header::CONTENT_RANGE, format!("bytes */{}", size));

            let mut response = builder
                .body(Body::new(http_body_util::Full::from(Bytes::from(
                    "Cannot serve multipart range requests",
                ))))
                .expect(NEVER_FAIL);

            response.headers_mut().remove(header::CONTENT_TYPE);
            response.headers_mut().remove(header::CONTENT_ENCODING);
            *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            response
        }

        Some(Err(RangeError::Unsatisfiable)) => {
            let mut response = builder.body(Body::empty()).expect(NEVER_FAIL);

            response.headers_mut().insert(
                header::CONTENT_RANGE,
                format!("bytes */{}", size).parse().expect(NEVER_FAIL),
            );
            response.headers_mut().remove(header::CONTENT_TYPE);
            response.headers_mut().remove(header::CONTENT_ENCODING);
            *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;

            response
        }

        // Not a range request
        None => {
            let body = if let Some(reader) = maybe_reader {
                let mut buffer: Vec<u8> = Vec::with_capacity(size as usize);
                if reader.take(size).read_to_end(&mut buffer).await.is_err() {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                Body::new(http_body_util::Full::from(buffer))
            } else {
                Body::empty()
            };

            let mut response = builder.body(body).expect(NEVER_FAIL);

            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, size.into());
            response
        }
    }
}

pin_project! {
    // NOTE: This could potentially be upstreamed to `http-body`.
    /// Adapter that turns an [`impl AsyncRead`][tokio::io::AsyncRead] to an [`impl Body`][http_body::Body].
    #[derive(Debug)]
    pub struct AsyncReadBody<T> {
        #[pin]
        reader: ReaderStream<T>,
    }
}

impl<T> AsyncReadBody<T>
where
    T: AsyncRead,
{
    /// Create a new [`AsyncReadBody`] wrapping the given reader,
    /// with a specific read buffer capacity
    pub fn with_capacity(read: T, capacity: usize) -> Self {
        Self {
            reader: ReaderStream::with_capacity(read, capacity),
        }
    }

    fn with_capacity_limited(
        read: T,
        capacity: usize,
        max_read_bytes: u64,
    ) -> AsyncReadBody<Take<T>> {
        AsyncReadBody {
            reader: ReaderStream::with_capacity(read.take(max_read_bytes), capacity),
        }
    }
}

impl<T> http_body::Body for AsyncReadBody<T>
where
    T: AsyncRead,
{
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        match std::task::ready!(self.project().reader.poll_next(cx)) {
            Some(Ok(chunk)) => Poll::Ready(Some(Ok(http_body::Frame::data(chunk)))),
            Some(Err(err)) => Poll::Ready(Some(Err(err))),
            None => Poll::Ready(None),
        }
    }
}
