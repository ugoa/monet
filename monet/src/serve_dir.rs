mod backend;
mod content_encoding;

use std::{
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

use bytes::Bytes;
use http::{
    HeaderValue, Method, StatusCode, Uri,
    header::{self},
};
use httpdate::HttpDate;
use percent_encoding::percent_decode;

use crate::{
    Handler, IntoResponse, Request, Response, ResponseFuture,
    runtime::fs::{self, File},
    serve_dir::{backend::TokioBackend, content_encoding::SupportedEncodings},
    state::States,
};

const DEFAULT_CAPACITY: usize = 65536;

#[derive(Clone, Debug)]
pub struct MyServeDir<B = TokioBackend> {
    base: PathBuf,
    redirect_path_prefix: String,
    buf_chunk_size: usize,
    ignore_multi_range_requests: bool,
    precompressed_variants: Option<PrecompressedVariants>,
    // This is used to specialize implementation for single files
    variant: ServeVariant,
    call_fallback_on_method_not_allowed: bool,
    backend: B,
}

#[derive(Clone, Debug)]
pub struct ServeDir {
    base: PathBuf,
    buf_chunk_size: usize,
    append_index_html_on_directory: bool,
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

impl ServeDir {
    pub fn new<P>(path: P) -> Self
    where
        P: AsRef<Path>,
    {
        let mut base = PathBuf::from(".");
        base.push(path.as_ref());

        Self {
            base,
            buf_chunk_size: DEFAULT_CAPACITY,
            append_index_html_on_directory: true,
        }
    }
}

impl Handler for ServeDir {
    fn call<'a>(&'a self, _states: &'a States, req: Request) -> ResponseFuture<'a> {
        Box::pin(async move {
            if [Method::GET, Method::HEAD].contains(req.method()) {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }

            let Some(path) = build_and_validate_path(&self.base, req.uri().path()) else {
                return StatusCode::NOT_FOUND.into_response();
            };

            let buf_size = self.buf_chunk_size;
            let append = self.append_index_html_on_directory;

            match open_file(req, path, buf_size, append).await {
                Ok(OpenFileOutput::FileOpened(file_output)) => build_response(*file_output).await,
                Err(e) => panic!("normal error {e}"),
                _ => panic!("fetal error"),
            }
        })
    }
}

async fn build_response(output: FileOpened) -> Response {
    let mut resp = if let Some(file) = output.file {
        let buffer = file.read_to_end(output.buf_size).await.unwrap();

        let bytes: Bytes = buffer.into();
        bytes.into_response()
    } else {
        ().into_response()
    };

    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, output.mime);
    headers.insert(header::CONTENT_LENGTH, output.size.into());

    if let Some(last_modified) = output.last_modified {
        headers.insert(
            header::LAST_MODIFIED,
            HeaderValue::from_str(&last_modified.to_string()).unwrap(),
        );
    }
    resp
}

fn parse_to_systime(value: &HeaderValue) -> Option<SystemTime> {
    std::str::from_utf8(value.as_bytes())
        .ok()
        .and_then(|value| httpdate::parse_http_date(value).ok())
}

pub(super) async fn open_file(
    req: Request,
    mut file_path: PathBuf,
    buf_size: usize,
    append: bool,
) -> std::io::Result<OpenFileOutput> {
    if let Some(output) = maybe_append(&mut file_path, req.uri(), append).await {
        return Ok(output);
    }

    let mime = mime_guess::from_path(&file_path)
        .first_raw()
        .map(HeaderValue::from_static)
        .unwrap_or_else(|| HeaderValue::from_static(mime::APPLICATION_OCTET_STREAM.as_ref()));

    let (maybe_file, metadata) = if req.method() == Method::HEAD {
        (None, fs::metadata(&file_path).await?)
    } else {
        let file = match File::open(&file_path).await {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::InvalidInput => {
                return Ok(OpenFileOutput::InvalidFilename);
            }
            Err(err) => return Err(err),
        };

        let metadata = file.metadata().await?;
        (Some(file), metadata)
    };

    let last_modified: Option<SystemTime> = metadata.modified().ok();

    if let Some(since) = req
        .headers()
        .get(header::IF_UNMODIFIED_SINCE)
        .and_then(parse_to_systime)
        && last_modified.is_none_or(|this| this >= since)
    {
        return Ok(OpenFileOutput::PreconditionFailed);
    }

    if let Some(since) = req
        .headers()
        .get(header::IF_MODIFIED_SINCE)
        .and_then(parse_to_systime)
        && last_modified.is_some_and(|this| this <= since)
    {
        return Ok(OpenFileOutput::NotModified);
    }

    Ok(OpenFileOutput::FileOpened(Box::new(FileOpened {
        file: maybe_file,
        size: metadata.len(),
        buf_size,
        mime,
        last_modified: last_modified.map(|time| time.into()),
    })))
}

async fn maybe_append(path: &mut PathBuf, uri: &Uri, append_index: bool) -> Option<OpenFileOutput> {
    if !fs::metadata(path).await.is_ok_and(|m| m.is_dir()) {
        return None;
    }

    if !append_index {
        return Some(OpenFileOutput::FileNotFound);
    }

    if uri.path().ends_with('/') {
        path.push("index.html");
        return None;
    }

    match append_slash_on_path(uri.clone()) {
        Ok(uri) => Some(OpenFileOutput::Redirect(uri.to_string())),
        Err(err) => Some(err),
    }
}

fn append_slash_on_path(uri: Uri) -> Result<Uri, OpenFileOutput> {
    let http::uri::Parts {
        scheme,
        authority,
        path_and_query,
        ..
    } = uri.into_parts();

    let mut uri_builder = Uri::builder();

    if let Some(scheme) = scheme {
        uri_builder = uri_builder.scheme(scheme);
    }

    if let Some(authority) = authority {
        uri_builder = uri_builder.authority(authority);
    }

    let uri_builder = if let Some(path_and_query) = path_and_query {
        if let Some(query) = path_and_query.query() {
            uri_builder.path_and_query(format!("{}/?{}", path_and_query.path(), query))
        } else {
            uri_builder.path_and_query(format!("{}/", path_and_query.path()))
        }
    } else {
        uri_builder.path_and_query("/")
    };

    uri_builder.build().map_err(|_err| {
        #[cfg(not(feature = "no-tracing"))]
        tracing::error!(err = ?_err, "redirect uri failed to build");

        OpenFileOutput::InvalidRedirectUri
    })
}

fn build_and_validate_path(base_path: &Path, requested_path: &str) -> Option<PathBuf> {
    let path = requested_path.trim_start_matches('/');

    dbg!(&base_path);
    dbg!(&requested_path);

    let path_decoded = percent_decode(path.as_ref()).decode_utf8().ok()?;
    let path_decoded = Path::new(&*path_decoded);

    let mut path_to_file = base_path.to_path_buf();
    for component in path_decoded.components() {
        match component {
            Component::Normal(comp) => {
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

pub(crate) enum OpenFileOutput {
    FileOpened(Box<FileOpened>),
    #[allow(dead_code)]
    Redirect(String),
    FileNotFound,
    PreconditionFailed,
    NotModified,
    InvalidRedirectUri,
    InvalidFilename,
}

pub(crate) struct FileOpened {
    pub(super) file: Option<File>,
    pub(super) size: u64,
    pub(super) buf_size: usize,
    pub(super) mime: HeaderValue,
    pub(super) last_modified: Option<HttpDate>,
}

#[allow(dead_code)]
pub(crate) enum FileRequestExtent {
    Full(File, u64),
    Head(u64),
}

#[derive(Clone, Copy, Debug, Default)]
struct PrecompressedVariants {
    gzip: bool,
    deflate: bool,
    br: bool,
    zstd: bool,
}

impl SupportedEncodings for PrecompressedVariants {
    fn gzip(&self) -> bool {
        self.gzip
    }

    fn deflate(&self) -> bool {
        self.deflate
    }

    fn br(&self) -> bool {
        self.br
    }

    fn zstd(&self) -> bool {
        self.zstd
    }
}
