Sets the largest request body, in bytes, that the routes it wraps accept.

Without it, the limit is 2 MiB, or 4 MiB for each message of a gRPC call. A route that takes file
uploads usually needs more:

```rust
use monet::{Request, Router, middleware::BodyLimit, router::post};
async fn upload(_req: Request) {}

let app = Router::new()
    .at("/upload", post(upload))
    .wrap(BodyLimit(50 * 1024 * 1024));
```

The limit kicks in when a handler reads the body, with
[`Request::into_bytes`](crate::Request::into_bytes),
[`Request::into_json`](crate::Request::into_json), [`Request::into_form`](crate::Request::into_form)
or a multipart reader. A body over the limit gives an error that turns into `413 Payload Too Large`.
If the request states its size up front in a `Content-Length` header, the error comes before any of
the body is read.
