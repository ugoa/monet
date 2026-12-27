Runs around requests, before the handler and after it.

The simplest middleware is an `async fn` that takes the [`Request`](crate::Request) and the
[`Next`] step, followed by any states as references. It calls `next.run(req)` to pass the request
on, and can change the request before that or the response after:

```rust
use monet::{Next, Request, Response};

async fn log(req: Request, next: Next<'_>) -> Response {
    let path = req.uri().path().to_owned();
    let response = next.run(req).await;
    println!("{path} -> {}", response.status());
    response
}
```

A type that implements [`Middleware`] works too. That's the better fit for middleware with
settings, like the ones in this module, or middleware a library ships for others to use:

```rust
use monet::http::HeaderValue;
use monet::{Middleware, Next, Request, Response};

struct PoweredBy(&'static str);

impl Middleware for PoweredBy {
    async fn transform(&self, req: Request, next: Next<'_>) -> Response {
        let mut response = next.run(req).await;
        response
            .headers_mut()
            .insert("x-powered-by", HeaderValue::from_static(self.0));
        response
    }
}
```

Such a middleware reads the worker's states with [`Next::state`], and lists their types in
[`Middleware::required_state`](crate::Middleware::required_state), so a worker that lacks one
refuses to start.
