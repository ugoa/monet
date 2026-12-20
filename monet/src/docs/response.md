Turns the values that handlers return into HTTP responses.

A handler can return any type that implements [`IntoResponse`]. monet implements it for the types
that web apps return most often, and picks a fitting `Content-Type` for each:

```rust
use monet::http::StatusCode;
use monet::{Html, Json, Redirect, Request};

// text/plain
async fn text(_req: Request) -> &'static str {
    "Hello"
}

// text/html
async fn page(_req: Request) -> Html<&'static str> {
    Html("<h1>Hello</h1>")
}

// application/json, from anything that implements `serde::Serialize`
async fn user(_req: Request) -> Json<Vec<&'static str>> {
    Json(vec!["ann", "bob"])
}

// an empty response with this status
async fn gone(_req: Request) -> StatusCode {
    StatusCode::GONE
}

// 303 See Other, with a Location header
async fn login(_req: Request) -> Redirect {
    Redirect::to("/dashboard")
}

// an empty 200 OK
async fn ping(_req: Request) {}
```

Bytes, such as a `Vec<u8>`, become `application/octet-stream`, and an `http::Response` that you
build yourself is sent as it is.

# Status codes and headers

A tuple adds a status code, headers, or both, in front of any body. Headers come as an array of
name and value pairs, and replace the body's own headers of the same name:

```rust
use monet::http::{StatusCode, header};
use monet::{IntoResponse, Json, Request};

async fn create(_req: Request) -> impl IntoResponse {
    (
        StatusCode::CREATED,
        [(header::LOCATION, "/items/1")],
        Json(vec![1]),
    )
}

async fn stylesheet(_req: Request) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css")], "h1 { color: teal; }")
}
```

`impl IntoResponse` saves you from writing out the exact tuple type.

# Errors

A handler that can fail returns this module's [`Result`], and uses `?` on anything that can become a
response. The error is then sent instead of the normal response:

```rust
use monet::http::StatusCode;
use monet::{Json, Request, response::Result};

#[derive(serde::Deserialize)]
struct NewItem {
    name: String,
}

async fn add(req: Request) -> Result<String> {
    // a body that isn't valid JSON for `NewItem` becomes a 400 or 422 response
    let Json(item) = req.into_json::<NewItem>().await?;
    if item.name.is_empty() {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "the name is empty").into());
    }
    Ok(format!("added {}", item.name))
}
```

Each error type that monet returns, such as [`JsonError`](crate::error::JsonError) or
[`PathError`](crate::error::PathError), already knows its status code and message. Your own error
types work the same way once they implement [`IntoResponse`].

# Your own types

Implementing [`IntoResponse`] lets a type of your app be returned from any handler:

```rust
use monet::http::StatusCode;
use monet::{IntoResponse, Request, Response};

enum AppError {
    NotFound,
    Database(String),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::NotFound => StatusCode::NOT_FOUND.into_response(),
            AppError::Database(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
}

async fn show(_req: Request) -> Result<String, AppError> {
    Err(AppError::NotFound)
}
```
