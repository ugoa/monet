The errors that monet returns when a request can't be read the way a handler asks.

Each method that reads a request has its own error type:
[`Request::into_json`](crate::Request::into_json) returns a [`JsonError`],
[`Request::path`](crate::Request::path) a [`PathError`], and so on. Each of them knows which status
code fits, and turns into a plain-text response with that status and a short message. So a handler
can just use `?` on them and leave the response to monet:

```rust
use monet::{Json, Request, response::Result};

#[derive(serde::Deserialize)]
struct Signup {
    name: String,
}

async fn signup(req: Request) -> Result<String> {
    // a body that isn't JSON gives a 400, and JSON without a `name` gives a 422
    let Json(Signup { name }) = req.into_json().await?;
    Ok(format!("welcome, {name}"))
}
```

# Status codes

| Error              | Returned by                                    | Status codes       |
|--------------------|------------------------------------------------|--------------------|
| [`BytesError`]     | `into_bytes`, and the body readers below       | 400, 413           |
| [`JsonError`]      | `into_json`                                    | 400, 413, 415, 422 |
| [`FormError`]      | `into_form`                                    | 400, 413, 415, 422 |
| [`QueryError`]     | `query_params`                                 | 400                |
| [`PathError`]      | `path`                                         | 400, 500           |
| [`MultipartError`] | `into_multipart`, with the `multipart` feature | 400, 413, 415, 422 |

Roughly: `415 Unsupported Media Type` means the request has the wrong `Content-Type`,
`400 Bad Request` means the data can't be parsed at all, `422 Unprocessable Entity` means it
parses but doesn't fit the type the handler asks for, and `413 Payload Too Large` means the body
is over the [body size limit](crate::middleware#body-size-limit). A `500` from [`PathError`] means
the handler asks for path parameters on a route that has none, which is a bug in the app.

Each error also has a `status` method, and its variants say what went wrong, so a handler that
wants to answer differently can match on them.

# A custom error format

The responses monet builds for these errors are plain text. An API that answers every error in
JSON can turn them into an error type of its own. They all implement the [`Rejection`] trait, so
one `From` implementation covers all of them:

```rust
use monet::http::StatusCode;
use monet::{IntoResponse, Json, Request, Response, error::Rejection};

struct ApiError {
    status: StatusCode,
    message: String,
}

impl<E: Rejection> From<E> for ApiError {
    fn from(err: E) -> Self {
        Self { status: err.status(), message: err.to_string() }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({ "error": self.message });
        (self.status, Json(body)).into_response()
    }
}

#[derive(serde::Deserialize)]
struct Signup {
    name: String,
}

async fn signup(req: Request) -> Result<String, ApiError> {
    let Json(Signup { name }) = req.into_json().await?;
    Ok(format!("welcome, {name}"))
}
```

# Errors inside other errors

An app that collects all its errors in one type, such as [`anyhow::Error`](https://docs.rs/anyhow),
can lose a monet error's status code along the way. [`find_rejection`] digs through an error and
the chain of errors behind it, and returns the response of the first monet error it finds.
Everything else can then become a `500`:

```rust
use monet::http::StatusCode;
use monet::{IntoResponse, Response, error::find_rejection};

struct AppError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        find_rejection(self.0.as_ref()).unwrap_or_else(|| {
            eprintln!("{:#}", self.0);
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        })
    }
}
```

# Logging

When one of these errors turns into a response, monet logs it with
[`tracing`](https://docs.rs/tracing) under the target `monet::rejection`. An error with a `5xx`
status is logged at the `ERROR` level, since it points to a problem in the app. The others are the
client's fault, so they're logged at the `TRACE` level and stay quiet unless the app's log filter
turns them on, for example with `monet::rejection=trace`.

# Other types

[`BodyError`] is what a request or response [`Body`](crate::Body) gives when something goes wrong
while it streams, such as a connection that closes halfway through an upload. [`BoxError`] is
short for `Box<dyn Error + Send + Sync>`, the boxed error type that bodies and other parts of
monet accept.
