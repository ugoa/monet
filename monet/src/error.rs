use std::{error::Error as StdError, fmt};

use http::StatusCode;
use thiserror::Error as ThisError;

use crate::response::{IntoResponse, Response};

type JsonDataError = serde_path_to_error::Error<serde_json::Error>;
type FormDataError = serde_path_to_error::Error<serde_html_form::de::Error>;
type UrlDataError = serde_path_to_error::Error<serde_urlencoded::de::Error>;

/// Builds the response for a rejected request, and logs the rejection. A 5xx means a mistake in
/// the app, so it's logged as an error; a 4xx is the client's mistake, so it's logged at TRACE.
pub(crate) fn reject(status: StatusCode, text: String) -> Response {
    if status.is_server_error() {
        tracing::error!(target: "monet::rejection", status = status.as_u16(), "{text}");
    } else {
        tracing::trace!(target: "monet::rejection", status = status.as_u16(), "{text}");
    }
    (status, text).into_response()
}

macro_rules! rejection {
    ($ty:ty) => {
        impl IntoResponse for $ty {
            fn into_response(self) -> Response {
                reject(self.status(), self.to_string())
            }
        }
    };
}

/// Why [`Request::into_bytes`](crate::Request::into_bytes) failed.
#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum BytesError {
    #[error("Failed to read the request body: {0}")]
    Body(#[source] BodyError),
    #[error("The request body is larger than the limit of {limit} bytes")]
    TooLarge { limit: usize },
}

impl BytesError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Body(_) => StatusCode::BAD_REQUEST,
            Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
        }
    }
}
rejection!(BytesError);

/// Why [`Request::into_json`](crate::Request::into_json) failed.
#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum JsonError {
    #[error("Expected a request with `Content-Type: application/json`")]
    MissingContentType,
    #[error("Failed to parse the request body as JSON: {0}")]
    Syntax(#[source] serde_json::Error),
    #[error("Failed to deserialize the JSON body into the target type: {0}")]
    Data(#[source] JsonDataError),
    #[error(transparent)]
    Bytes(#[from] BytesError),
}

impl JsonError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::MissingContentType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::Syntax(_) => StatusCode::BAD_REQUEST,
            Self::Data(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Bytes(err) => err.status(),
        }
    }
}
rejection!(JsonError);

/// Why [`Request::into_form`](crate::Request::into_form) failed.
#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum FormError {
    #[error("Expected a request with `Content-Type: application/x-www-form-urlencoded`")]
    MissingContentType,
    /// The form came in the query string of a GET request.
    #[error("Failed to deserialize the form in the query string: {0}")]
    Query(#[source] FormDataError),
    /// The form came in the request body.
    #[error("Failed to deserialize the form body into the target type: {0}")]
    Body(#[source] FormDataError),
    #[error(transparent)]
    Bytes(#[from] BytesError),
}

impl FormError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::MissingContentType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::Query(_) => StatusCode::BAD_REQUEST,
            Self::Body(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Bytes(err) => err.status(),
        }
    }
}
rejection!(FormError);

/// Why [`Request::query_params`](crate::Request::query_params) failed.
#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum QueryError {
    #[error("Failed to deserialize the query string: {0}")]
    Data(#[source] UrlDataError),
}

impl QueryError {
    pub fn status(&self) -> StatusCode {
        StatusCode::BAD_REQUEST
    }
}
rejection!(QueryError);

/// Why [`Request::path`](crate::Request::path) failed.
#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum PathError {
    /// The matched route has no path parameters: a mistake in the app, not in the request.
    #[error("The matched route has no path parameters")]
    MissingParams,
    #[error("Invalid UTF-8 in the path parameter `{key}`")]
    InvalidUtf8 { key: String },
    #[error("Failed to deserialize the path parameters: {0}")]
    Data(#[source] UrlDataError),
}

impl PathError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::MissingParams => StatusCode::INTERNAL_SERVER_ERROR,
            Self::InvalidUtf8 { .. } | Self::Data(_) => StatusCode::BAD_REQUEST,
        }
    }
}
rejection!(PathError);

/// Why reading a [`Multipart`](crate::multipart::Multipart) form failed.
#[cfg(feature = "multipart")]
#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum MultipartError {
    #[error("Expected a request with `Content-Type: multipart/form-data` and a boundary")]
    MissingContentType,
    #[error("The request body is larger than the limit of {limit} bytes")]
    TooLarge { limit: u64 },
    #[error("Failed to read the multipart form: {0}")]
    Malformed(#[source] multer::Error),
}

#[cfg(feature = "multipart")]
impl From<multer::Error> for MultipartError {
    fn from(err: multer::Error) -> Self {
        match err {
            multer::Error::StreamSizeExceeded { limit }
            | multer::Error::FieldSizeExceeded { limit, .. } => Self::TooLarge { limit },
            err => Self::Malformed(err),
        }
    }
}

#[cfg(feature = "multipart")]
impl MultipartError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::MissingContentType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Malformed(_) => StatusCode::BAD_REQUEST,
        }
    }
}
#[cfg(feature = "multipart")]
rejection!(MultipartError);

/// Any error from reading a request, for handlers that use `?` on several kinds of input.
#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bytes(#[from] BytesError),
    #[error(transparent)]
    Json(#[from] JsonError),
    #[error(transparent)]
    Form(#[from] FormError),
    #[error(transparent)]
    Query(#[from] QueryError),
    #[error(transparent)]
    Path(#[from] PathError),
    #[cfg(feature = "multipart")]
    #[error(transparent)]
    Multipart(#[from] MultipartError),
    #[cfg(feature = "ws")]
    #[error(transparent)]
    Upgrade(#[from] crate::websocket::UpgradeError),
}

impl Error {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Bytes(err) => err.status(),
            Self::Json(err) => err.status(),
            Self::Form(err) => err.status(),
            Self::Query(err) => err.status(),
            Self::Path(err) => err.status(),
            #[cfg(feature = "multipart")]
            Self::Multipart(err) => err.status(),
            #[cfg(feature = "ws")]
            Self::Upgrade(err) => err.status(),
        }
    }
}

/// Each error gives its own response, so headers such as an `UpgradeError`'s
/// `Sec-WebSocket-Version` are kept.
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        match self {
            Self::Bytes(err) => err.into_response(),
            Self::Json(err) => err.into_response(),
            Self::Form(err) => err.into_response(),
            Self::Query(err) => err.into_response(),
            Self::Path(err) => err.into_response(),
            #[cfg(feature = "multipart")]
            Self::Multipart(err) => err.into_response(),
            #[cfg(feature = "ws")]
            Self::Upgrade(err) => err.into_response(),
        }
    }
}

#[derive(Debug)]
pub struct BodyError {
    inner: BoxError,
}

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

impl BodyError {
    pub fn new(error: impl Into<BoxError>) -> Self {
        Self {
            inner: error.into(),
        }
    }

    #[must_use]
    pub fn into_inner(self) -> BoxError {
        self.inner
    }
}

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl StdError for BodyError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&*self.inner)
    }
}
