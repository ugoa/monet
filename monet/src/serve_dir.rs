mod backend;
pub(crate) mod content_encoding;
pub(crate) mod headers;
pub(crate) mod open_file;
mod serve_file;
#[cfg(test)]
mod tests;

use std::{
    future::Future,
    io,
    num::NonZeroUsize,
    path::{Component, Path, PathBuf},
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, ready},
};

use bytes::Bytes;
use http::{
    HeaderValue, Method, StatusCode,
    header::{self},
};
use percent_encoding::percent_decode;

pub use self::serve_file::ServeFile;
use crate::{
    Handler, IntoResponse, NEVER_FAIL, Request, Response, ResponseFut,
    body::Body,
    handler::IntoHandler,
    router::{method_not_allowed, url::MatchedNestedPath},
    serve_dir::{
        backend::{File, FsBackend},
        content_encoding::{Encoding, PrecompressedVariants, encodings},
        open_file::{FileOpened, FileRequestExtent, OpenFileOutput, RangeError},
    },
    state::States,
};

const DEFAULT_CAPACITY: NonZeroUsize = NonZeroUsize::new(256 * 1024).unwrap();

#[derive(Clone, Debug)]
pub struct ServeDir<B = FsBackend> {
    base: PathBuf,
    mounted: bool,
    fallback: Option<Rc<dyn Handler>>,
    buf_chunk_size: NonZeroUsize,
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
            backend: FsBackend,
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
            backend: FsBackend,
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
    /// before semantic range validation, so overlapping or otherwise unsatisfiable multi-range
    /// requests are also ignored. Malformed range headers, which include reversed ranges such as
    /// `bytes=3-1`, and unsatisfiable single-range requests still result in
    /// `416 Range Not Satisfiable`.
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

    /// Sets how many bytes of a file are read and sent at a time.
    ///
    /// The default is 256 KiB.
    pub fn with_buf_chunk_size(mut self, chunk_size: NonZeroUsize) -> Self {
        self.buf_chunk_size = chunk_size;
        self
    }
}

impl Handler for ServeDir {
    fn call<'a>(&'a self, states: &'a States, req: Request) -> ResponseFut<'a> {
        Box::pin(async move {
            if ![Method::GET, Method::HEAD].contains(req.method()) {
                return method_not_allowed("GET, HEAD".to_string());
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
                Ok(OpenFileOutput::FileOpened(file_output)) => build_response(*file_output),

                Ok(OpenFileOutput::Redirect { location }) => (
                    StatusCode::TEMPORARY_REDIRECT,
                    [(header::LOCATION, location)],
                )
                    .into_response(),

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
                    // A 304 must carry the same Vary as the 200 it stands for.
                    if precompression_configured {
                        resp.headers_mut()
                            .insert(header::VARY, HeaderValue::from_static("accept-encoding"));
                    }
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

fn build_response(output: FileOpened) -> Response {
    let (maybe_body, size) = match output.extent {
        FileRequestExtent::Full(body, size) => (Some(body), size),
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
            let body = maybe_body.unwrap_or_else(Body::empty);
            builder
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {}-{}/{}", range.start(), range.end(), size),
                )
                .header(header::CONTENT_LENGTH, open_file::range_len(&range, size))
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
            let body = maybe_body.unwrap_or_else(Body::empty);
            let mut response = builder.body(body).expect(NEVER_FAIL);

            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, size.into());
            response
        }
    }
}

type ReadAt = Pin<Box<dyn Future<Output = (io::Result<usize>, Vec<u8>)>>>;

/// The body of a file response: `len` bytes of the file, starting at `pos`, read and sent one
/// chunk at a time.
pub(super) struct FileBody<F> {
    file: Rc<F>,
    pos: u64,
    remaining: u64,
    chunk_size: NonZeroUsize,
    read: Option<ReadAt>,
}

impl<F: File> FileBody<F> {
    pub(super) fn new(file: F, pos: u64, len: u64, chunk_size: NonZeroUsize) -> Self {
        Self {
            file: Rc::new(file),
            pos,
            remaining: len,
            chunk_size,
            read: None,
        }
    }
}

impl<F: File> http_body::Body for FileBody<F> {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, io::Error>>> {
        let this = self.get_mut();
        if this.remaining == 0 {
            return Poll::Ready(None);
        }

        let read = this.read.get_or_insert_with(|| {
            let file = Rc::clone(&this.file);
            let (pos, len) = (this.pos, this.remaining.min(this.chunk_size.get() as u64));
            Box::pin(async move { file.read_at(Vec::with_capacity(len as usize), pos).await })
        });
        let (result, mut buf) = ready!(read.as_mut().poll(cx));
        this.read = None;

        match result {
            // The file is shorter than the length that was promised in Content-Length.
            Ok(0) => {
                this.remaining = 0;
                Poll::Ready(Some(Err(io::ErrorKind::UnexpectedEof.into())))
            }
            Ok(_) => {
                buf.truncate(this.remaining.min(buf.len() as u64) as usize);
                this.pos += buf.len() as u64;
                this.remaining -= buf.len() as u64;
                Poll::Ready(Some(Ok(http_body::Frame::data(Bytes::from(buf)))))
            }
            Err(err) => {
                this.remaining = 0;
                Poll::Ready(Some(Err(err)))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.remaining)
    }
}
