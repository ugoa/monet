The errors that monet returns when a request can't be read the way a handler asks.

Each method that reads a request has its own error type:
[`Request::into_json`](crate::Request::into_json) returns a [`JsonError`],
[`Request::path`](crate::Request::path) a [`PathError`], and so on. Each of these errors knows
the status code that fits it, and turns into a plain-text response with that status and a short
message. So a handler can use `?` on them and leave the response to monet:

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

As a rule, `415 Unsupported Media Type` means the request has the wrong `Content-Type`, `400 Bad
Request` means the data can't be parsed at all, `422 Unprocessable Entity` means it parses but
doesn't fit the type that the handler asks for, and `413 Payload Too Large` means the body is
over the [body size limit](crate::middleware#body-size-limit). A `500` from [`PathError`] means
that the handler asks for path parameters on a route that has none, which is a bug in the app.

Each error also has a `status` method, and its variants say what went wrong, so a handler can
match on them when it wants to answer in its own way.

# Your own error format

The response that monet builds is plain text. An API that answers every error in JSON can turn
each of these errors into its own type. They all implement the [`Rejection`] trait, so a single
`From` implementation covers every one of them:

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

An app that collects its errors in one type, such as an [`anyhow::Error`](https://docs.rs/anyhow),
can lose the status code of a monet error on the way. [`find_rejection`] looks through an error and
the chain of errors that caused it, and returns the response of the first monet error it finds.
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
status is logged at the `ERROR` level, because it points to a problem in the app. Other errors are
caused by the client, and are logged at the `TRACE` level, so they stay quiet unless the app's log
filter turns them on, for example with `monet::rejection=trace`.

# Other types

[`BodyError`] is the error of a request or response [`Body`](crate::Body) while it streams, such as
a connection that closes halfway through an upload. [`BoxError`] is a short name for
`Box<dyn Error + Send + Sync>`, the boxed error type that bodies and other parts of monet accept.
