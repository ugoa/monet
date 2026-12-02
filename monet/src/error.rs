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

/// An error from reading a request, such as a [`JsonError`]. Each one has a status and a message,
/// and converts into its own response.
///
/// Name it in a bound to accept any of monet's request errors, for example to give them all the
/// app's own format:
///
/// ```
/// use http::StatusCode;
/// use monet::{IntoResponse, Json, Rejection, Request, Response};
///
/// struct ApiError {
///     status: StatusCode,
///     message: String,
/// }
///
/// impl<E: Rejection> From<E> for ApiError {
///     fn from(err: E) -> Self {
///         Self { status: err.status(), message: err.to_string() }
///     }
/// }
///
/// impl IntoResponse for ApiError {
///     fn into_response(self) -> Response {
///         let body = serde_json::json!({ "error": self.message });
///         (self.status, Json(body)).into_response()
///     }
/// }
///
/// async fn signup(req: Request) -> Result<String, ApiError> {
///     let Json(name) = req.into_json::<String>().await?;
///     Ok(format!("welcome, {name}"))
/// }
/// ```
///
/// The blanket `From` rules out a `From` impl for another crate's error type, such as
/// `From<sqlx::Error> for ApiError`. The two would conflict (E0119), because monet could
/// implement `Rejection` for that type in a later version. `From` for the app's own types is
/// still fine. For one error type that takes monet's errors and any others with `?`, build it on
/// `anyhow::Error` and find monet's errors in it with [`find_rejection`].
///
/// It is sealed: only monet's own errors implement it.
pub trait Rejection: StdError + IntoResponse + Send + Sync + 'static + sealed::Sealed {
    fn status(&self) -> StatusCode;
}

pub(crate) mod sealed {
    pub trait Sealed {
        /// The response that the error converts into.
        fn to_response(&self) -> crate::Response;
    }
}

/// Implements [`Rejection`] and [`IntoResponse`] for a request error. Without a response
/// expression, the response is the status and the message.
macro_rules! impl_rejection {
    ($ty:ty) => {
        impl_rejection!($ty, |err| $crate::error::reject(
            err.status(),
            err.to_string()
        ));
    };
    ($ty:ty, |$err:ident| $response:expr) => {
        impl $crate::error::sealed::Sealed for $ty {
            fn to_response(&self) -> $crate::Response {
                let $err = self;
                $response
            }
        }

        impl $crate::error::Rejection for $ty {
            fn status(&self) -> http::StatusCode {
                <$ty>::status(self)
            }
        }

        impl $crate::IntoResponse for $ty {
            fn into_response(self) -> $crate::Response {
                $crate::error::sealed::Sealed::to_response(&self)
            }
        }
    };
}
#[cfg(feature = "ws")]
pub(crate) use impl_rejection;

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
impl_rejection!(BytesError);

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
impl_rejection!(JsonError);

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
impl_rejection!(FormError);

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
impl_rejection!(QueryError);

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
impl_rejection!(PathError);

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
impl_rejection!(MultipartError);

/// Why [`render!`](crate::render) failed: the worker has no [`View`](crate::View), there's no
/// template of that name, or the template failed while rendering, for example by calling a filter
/// on the wrong type of value.
///
/// It's a mistake in the app rather than in the request, so its response is a `500`. The details,
/// which name the template and the line, are logged rather than sent, because they can reveal the
/// template's source.
#[cfg(feature = "view")]
#[derive(ThisError, Debug)]
#[error(transparent)]
pub struct RenderError(pub(crate) RenderErrorKind);

#[cfg(feature = "view")]
#[derive(ThisError, Debug)]
pub(crate) enum RenderErrorKind {
    #[error(
        "There is no `View` on this thread. Add one to the states in the app factory; `render!` \
         works in handlers, middleware and jobs, which run on a worker's thread"
    )]
    NoView,
    #[error("Failed to render a template: {0}")]
    Template(#[source] minijinja::Error),
}

#[cfg(feature = "view")]
impl RenderError {
    pub(crate) fn template(err: minijinja::Error) -> Self {
        Self(RenderErrorKind::Template(err))
    }
}

#[cfg(feature = "view")]
impl IntoResponse for RenderError {
    fn into_response(self) -> Response {
        tracing::error!(target: "monet::view", "{self}");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to render the page",
        )
            .into_response()
    }
}

/// The response of the first of monet's request errors in `err` or its sources, or `None` if
/// there is none.
///
/// It finds a monet error that `?` has turned into a more general error, such as an
/// `anyhow::Error` or a `Box<dyn Error>`, and also one that the app has wrapped with context. An
/// app whose handlers return one catch-all error can then answer the client's mistakes with
/// monet's own 4xx, and everything else with a 500:
///
/// ```
/// use http::StatusCode;
/// use monet::{IntoResponse, Response};
///
/// struct AppError(anyhow::Error);
///
/// impl<E: Into<anyhow::Error>> From<E> for AppError {
///     fn from(err: E) -> Self {
///         Self(err.into())
///     }
/// }
///
/// impl IntoResponse for AppError {
///     fn into_response(self) -> Response {
///         monet::find_rejection(self.0.as_ref()).unwrap_or_else(|| {
///             tracing::error!("{:#}", self.0);
///             StatusCode::INTERNAL_SERVER_ERROR.into_response()
///         })
///     }
/// }
/// ```
pub fn find_rejection(err: &(dyn StdError + 'static)) -> Option<Response> {
    fn response_of<E: Rejection>(err: &(dyn StdError + 'static)) -> Option<Response> {
        err.downcast_ref::<E>().map(sealed::Sealed::to_response)
    }

    const TYPES: &[fn(&(dyn StdError + 'static)) -> Option<Response>] = &[
        response_of::<BytesError>,
        response_of::<JsonError>,
        response_of::<FormError>,
        response_of::<QueryError>,
        response_of::<PathError>,
        #[cfg(feature = "multipart")]
        response_of::<MultipartError>,
        #[cfg(feature = "ws")]
        response_of::<crate::websocket::UpgradeError>,
    ];

    let mut current = Some(err);
    while let Some(err) = current {
        if let Some(resp) = TYPES.iter().find_map(|response_of| response_of(err)) {
            return Some(resp);
        }
        current = err.source();
    }
    None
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

#[cfg(test)]
mod tests {
    use std::{error::Error as StdError, io};

    use anyhow::Context;
    use http::StatusCode;

    use super::{BytesError, JsonError, PathError, Rejection, find_rejection};

    fn status_of(err: &(dyn StdError + 'static)) -> Option<StatusCode> {
        find_rejection(err).map(|resp| resp.status())
    }

    #[test]
    fn a_rejection_in_an_anyhow_error_keeps_its_own_response() {
        let err = anyhow::Error::from(JsonError::MissingContentType);
        assert_eq!(
            status_of(err.as_ref()),
            Some(StatusCode::UNSUPPORTED_MEDIA_TYPE)
        );

        let err: Box<dyn StdError + Send + Sync> = PathError::MissingParams.into();
        assert_eq!(status_of(&*err), Some(StatusCode::INTERNAL_SERVER_ERROR));
    }

    #[test]
    fn a_rejection_is_found_behind_context() {
        let err = Err::<(), _>(BytesError::TooLarge { limit: 10 })
            .context("reading the upload")
            .context("handling the request")
            .unwrap_err();
        let resp = find_rejection(err.as_ref()).unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            crate::block_on(http_body_util::BodyExt::collect(resp.into_body()))
                .unwrap()
                .to_bytes(),
            "The request body is larger than the limit of 10 bytes"
        );
    }

    #[test]
    fn an_error_without_a_rejection_has_no_response() {
        let err = anyhow::Error::from(io::Error::other("disk full")).context("saving");
        assert_eq!(status_of(err.as_ref()), None);
    }

    #[test]
    fn the_status_of_a_rejection_is_the_status_of_its_response() {
        fn generic<E: Rejection>(err: E) -> (StatusCode, StatusCode) {
            (err.status(), err.into_response().status())
        }
        assert_eq!(
            generic(JsonError::MissingContentType),
            (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            )
        );
    }
}
