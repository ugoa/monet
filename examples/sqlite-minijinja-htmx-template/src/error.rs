use http::StatusCode;
use monet::{FormError, IntoResponse, PathError, QueryError, RenderError, Response};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error(transparent)]
    Path(#[from] PathError),

    #[error(transparent)]
    Query(#[from] QueryError),

    #[error(transparent)]
    Form(#[from] FormError),

    /// `error_target` is a CSS selector for the element that shows the message.
    #[error("{message}")]
    InvalidTitle {
        message: &'static str,
        error_target: String,
    },

    /// An imported file that can't be read as a todo list.
    #[error("{0}")]
    InvalidFile(String),

    #[error("That todo no longer exists. Reload the page to see the current list.")]
    NotFound,

    #[error(transparent)]
    Template(#[from] RenderError),

    #[error(transparent)]
    Store(#[from] anyhow::Error),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Path(err) => return err.into_response(),
            Self::Query(err) => return err.into_response(),
            Self::Form(err) => return err.into_response(),
            Self::InvalidTitle {
                message,
                error_target,
            } => return invalid(message, &error_target),
            Self::InvalidFile(message) => return invalid(&message, "#import-error"),
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Template(_) | Self::Store(_) => {
                tracing::error!("{:#}", anyhow::Error::from(self));
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong on our side. Please try again.",
                )
                    .into_response();
            }
        };
        (status, self.to_string()).into_response()
    }
}

/// A 422 that htmx swaps into `error_target`, instead of into the target of the request, which
/// stays unchanged. The page lets htmx swap a 422, while it leaves other errors to the banner.
fn invalid(message: &str, error_target: &str) -> Response {
    let headers = [("hx-retarget", error_target), ("hx-reswap", "innerHTML")];
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        headers,
        message.to_owned(),
    )
        .into_response()
}
