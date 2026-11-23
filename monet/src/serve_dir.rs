mod backend;
pub(crate) mod content_encoding;
pub(crate) mod headers;
pub(crate) mod open_file;

use std::{
    path::{Component, Path, PathBuf},
    pin::Pin,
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

use crate::{
    Handler, IntoResponse, NEVER_FAIL, Request, Response, ResponseFuture,
    body::Body,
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
    redirect_path_prefix: String,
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
                                #[cfg(windows)]
                                {
                                    use std::os::windows::ffi::OsStrExt;
                                    if is_reserved_dos_name(|| comp.encode_wide()) {
                                        return None;
                                    }
                                }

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
            redirect_path_prefix: String::new(),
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
}

impl Handler for ServeDir {
    fn call<'a>(&'a self, _states: &'a States, req: Request) -> ResponseFuture<'a> {
        Box::pin(async move {
            if [Method::GET, Method::HEAD].contains(req.method()) {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }

            let Some(path_to_file) = self
                .variant
                .build_and_validate_path(&self.base, req.uri().path())
            else {
                return StatusCode::NOT_FOUND.into_response();
            };

            let redirect_path_prefix = self.redirect_path_prefix.clone();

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
                redirect_path_prefix,
                path_to_file,
                req,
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
                    StatusCode::NOT_FOUND.into_response()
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

                Err(err) => {
                    #[cfg(feature = "tracing")]
                    tracing::error!(error = %err, "Failed to read file");
                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                }
            }
        })
    }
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
            let (body, content_length): (Body, u64) = if let Some(mut reader) = maybe_reader {
                let range_size = range.end() - range.start() + 1;
                let mut buffer: Vec<u8> = Vec::with_capacity(range_size as usize);
                reader.read_to_end(&mut buffer).await.unwrap();
                (Body::new(http_body_util::Full::from(buffer)), range_size)
            } else {
                (Body::empty(), 0)
            };

            builder
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {}-{}/{}", range.start(), range.end(), size),
                )
                .header(header::CONTENT_LENGTH, content_length)
                .status(StatusCode::PARTIAL_CONTENT)
                .body(body)
                .unwrap()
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
            let mut response = if let Some(mut reader) = maybe_reader {
                let mut buffer: Vec<u8> = Vec::with_capacity(size as usize);
                reader.read_to_end(&mut buffer).await.unwrap();
                buffer.into_response()
            } else {
                ().into_response()
            };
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
