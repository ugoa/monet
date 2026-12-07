use std::{error::Error as StdError, fmt};

use http::StatusCode;
use thiserror::Error as ThisError;

use crate::response::{IntoResponse, Response};

type JsonDataError = serde_path_to_error::Error<serde_json::Error>;
type FormDataError = serde_path_to_error::Error<serde_html_form::de::Error>;

pub(crate) fn reject(status: StatusCode, text: String) -> Response {
    if status.is_server_error() {
        tracing::error!(target: "monet::rejection", status = status.as_u16(), "{text}");
    } else {
        tracing::trace!(target: "monet::rejection", status = status.as_u16(), "{text}");
    }
    (status, text).into_response()
}

pub trait Rejection: StdError + IntoResponse + Send + Sync + 'static + sealed::Sealed {
    fn status(&self) -> StatusCode;
}

pub(crate) mod sealed {
    pub trait Sealed {
        fn to_response(&self) -> crate::Response;
    }
}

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

#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum QueryError {
    #[error("Failed to deserialize the query string: {0}")]
    Data(#[source] FormDataError),
}

impl QueryError {
    pub fn status(&self) -> StatusCode {
        StatusCode::BAD_REQUEST
    }
}
impl_rejection!(QueryError);

#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum PathError {
    #[error("The matched route has no path parameters")]
    MissingParams,
    #[error("Invalid UTF-8 in the path parameter `{key}`")]
    InvalidUtf8 { key: String },
    #[error("Failed to deserialize the path parameters: {0}")]
    Data(#[source] FormDataError),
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
