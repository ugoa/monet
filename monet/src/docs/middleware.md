Middleware that runs around routes, and the trait for writing your own.

Middleware sits between the server and a group of routes. It sees each request before the handler
does, and each response after, so it suits work that many routes share, such as logging, CORS
headers, compression or time limits. [`Router::wrap`](crate::Router::wrap) adds it to the routes
that a router has so far:

```rust
use std::time::Duration;

use monet::{
    Request, Router,
    middleware::{BodyLimit, Cors, Timeout},
    router::post,
};
# async fn upload(_req: Request) {}

let app = Router::new()
    .at("/upload", post(upload))
    .wrap(Timeout::new(Duration::from_secs(30)))
    .wrap(BodyLimit(10 * 1024 * 1024))
    .wrap(Cors::new().allow_origins(["https://app.example.com"]));
```

The middleware wrapped last runs first, so in this example a request passes through `Cors`, then
`BodyLimit`, then `Timeout`, before it reaches the handler.
[Middleware](crate::router#middleware) on the router page covers the order in more detail, and
which middleware runs for paths that match no route.

# Writing middleware

The simplest middleware is an `async fn` that takes the [`Request`](crate::Request) and the
[`Next`] step, followed by any states as references. It calls `next.run(req)` to pass
the request on, and can change the request before that or the response after:

```rust
use monet::{Next, Request, Response};

async fn log(req: Request, next: Next<'_>) -> Response {
    let path = req.uri().path().to_owned();
    let response = next.run(req).await;
    println!("{path} -> {}", response.status());
    response
}
```

A type that implements [`Middleware`] works as well. This suits middleware with settings, such as
the ones in this module, and middleware that a library ships for others to use:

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

A middleware reads the worker's states via [`Next::state`], and lists their types in
[`Middleware::required_state`](crate::Middleware::required_state), so that a worker that lacks one
doesn't start.

# CORS

[`Cors`] lets pages from other origins call the routes it wraps, following the CORS rules that
browsers apply.

Browsers block a page on `https://app.example.com` from reading responses of
`https://api.example.com`, unless the API says that the page's origin is allowed. `Cors` adds the
headers that say so, for the origins, methods and headers that you list:

```rust
use std::time::Duration;

use monet::http::{Method, header};
use monet::{Request, Router, middleware::Cors, router::get};
# async fn items(_req: Request) {}

let cors = Cors::new()
    .allow_origins(["https://app.example.com"])
    .allow_methods([Method::PUT, Method::DELETE])
    .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
    .allow_credentials()
    .max_age(Duration::from_secs(600));

let app = Router::new()
    .at("/items", get(items).put(items).delete(items))
    .wrap(cors);
```

## Preflight requests

Before a cross-origin call that goes beyond a simple `GET`, `HEAD` or `POST`, a browser asks for
permission with an `OPTIONS` request, called a preflight. `Cors` answers the preflight itself,
also on routes that have no `OPTIONS` handler, with a `204` that lists what is allowed, or a `403`
for an origin that isn't allowed. For the actual request, it adds the CORS headers to the route's
response. A request without an `Origin` header comes from outside a browser, and passes through
untouched.

Wrap `Cors` last, so that it runs before middleware such as authentication. A preflight never
carries credentials, and an authentication check that ran first would reject it.

## Credentials

[`allow_credentials`](Cors::allow_credentials) lets the page send cookies and `Authorization`
headers. Browsers refuse that combined with "any origin", so setting both
[`allow_any_origin`](Cors::allow_any_origin) and `allow_credentials` panics.

# CSRF

[`Csrf`] refuses requests that a page on another site sends in the name of a logged-in user,
an attack called cross-site request forgery.

A browser adds a site's cookies to every request to that site, even when a form or script on
another site sent it. So a page on `https://evil.example` can post a form to your `/transfer`
route, and the handler sees a valid session. CORS doesn't help here: it only stops the page from
reading the response, after the handler already ran.

`Csrf` checks where a request comes from with two headers that browsers set, and that scripts
can't change, so no tokens in forms are needed:

```rust
use monet::{Request, Router, middleware::Csrf, router::post};
# async fn transfer(_req: Request) {}

let app = Router::new()
    .at("/transfer", post(transfer))
    .wrap(Csrf::new());
```

- `GET`, `HEAD` and `OPTIONS` requests always pass, so these handlers must not change data.
- `Sec-Fetch-Site`, which current browsers send, must be `same-origin` or `none`. `none` means that
  the user typed the address or used a bookmark.
- A browser that doesn't send it still sends `Origin`, whose host must match the request's `Host`.
- A request with neither header comes from outside a browser, such as `curl` or another server,
  and passes. It carries no user's cookies unless the client adds them itself.

Other requests get `403 Forbidden`. [`allow_origins`](Csrf::allow_origins) trusts pages on other
origins that you own, such as a frontend on `https://app.example.com`. A frontend that calls the
API with cookies usually needs the same list in [`Cors`], which then answers its preflight
requests.

Routes that other sites must be able to call, such as webhooks, go outside the `Csrf`: add them
after the `wrap`, or wrap only the routes that need it with
[`Route::wrap`](crate::router::Route::wrap). The check compares `Origin` with `Host`, so a proxy in
front of the server must pass `Host` on unchanged. A WebSocket handshake is a `GET` and isn't
checked: a WebSocket route that relies on cookies must check `Origin` itself.

# Request id

[`RequestId`] gives every request an id that makes it easy to follow through the logs. Every line
logged while the request runs carries it as `request_id`, and the response sends it back in
`x-request-id`. When someone reports a failed request, ask for that id, and its lines can be found
in the logs of every service it went through:

```rust
use monet::{Request, Router, middleware::RequestId, router::get};
# async fn orders(_req: Request) {}

let app = Router::new()
    .at("/orders", get(orders))
    .wrap(RequestId::new());
```

If the request already comes with an `x-request-id`, say from a load balancer, that one is kept.
Otherwise monet makes one like `3f9a0c1d2b4e5f67-42`: a random prefix for each worker plus a
count, so ids don't repeat after a restart or across servers. For another kind of id, such as
UUIDs, pass a closure to [`make_id`](RequestId::make_id).

An id can only contain visible ASCII characters, because spaces or control characters would mess
up the log lines. When a client sends one that doesn't fit, its request just gets a new id. When
`make_id` returns one, that's a bug in it: the request goes without an id, and an error shows up in
the logs. There's no separate length limit, since
[`Server::max_header_size`](crate::Server::max_header_size) already caps it along with the other
headers.

Add `RequestId` as the last `wrap`, so it runs before the other middleware and their log lines get
the id too. The one response that won't have an `x-request-id` is the `500 Internal Server Error`
for a handler that panicked, because monet sends it from outside the middleware.

# Compression

[`Compression`] compresses the responses of the routes it wraps. It needs the `compression`
feature.

It picks the best encoding that the client lists in `Accept-Encoding`: Zstandard, Brotli, gzip or
deflate, in that order when the client likes them equally, as [`ServeDir`](crate::ServeDir) does
for precompressed files. Text pages, JSON and scripts often
shrink to a fraction of their size, which makes pages load faster on slow networks:

```rust
# #[cfg(feature = "compression")] {
use monet::{Request, Router, middleware::Compression, router::get};

async fn report(_req: Request) -> String {
    "a long report ".repeat(1000)
}

let app = Router::new().at("/report", get(report)).wrap(Compression::new());
# }
```

It compresses text, JSON, JavaScript, XML, SVG and WebAssembly, and leaves other types alone,
because images, videos and archives are compressed already. It also skips:

- a [server-sent event](crate::sse) stream, because each open stream would keep an encoder of
  hundreds of KiB in memory for as long as the page stays open;
- a response that is already encoded, such as a precompressed file from
  [`ServeDir`](crate::ServeDir);
- a partial response to a `Range` request;
- a response with `Cache-Control: no-transform`;
- a body known to be smaller than [`min_size`](Compression::min_size), 1024 bytes by default.

Any other streaming body is compressed chunk by chunk, and each chunk is sent as soon as it is
compressed.

# Timeout

[`Timeout`] answers a request that the routes it wraps take too long to answer, with
`503 Service Unavailable` by default. A time limit protects the server from requests that hang,
such as a slow database query or an external API that never replies:

```rust
use std::time::Duration;

use monet::{Request, Router, middleware::Timeout, router::get};
# async fn report(_req: Request) {}

let app = Router::new()
    .at("/report", get(report))
    .wrap(Timeout::new(Duration::from_secs(10)));
```

When the limit is reached, the handler and the middleware inside the `Timeout` are dropped, which
cancels them at the `.await` they are waiting on. The limit includes reading the request body,
because handlers read the body themselves. [`status`](Timeout::status) picks another status for
the response, such as `504 Gateway Timeout` for a proxy.

# Body size limit

[`BodyLimit`] sets the largest request body, in bytes, that the routes it wraps accept. Without
it, the limit is 2 MiB, or 4 MiB for each message of a gRPC call. A route that takes file uploads
usually needs a larger one:

```rust
use monet::{Request, Router, middleware::BodyLimit, router::post};
# async fn upload(_req: Request) {}

let app = Router::new()
    .at("/upload", post(upload))
    .wrap(BodyLimit(50 * 1024 * 1024));
```

The limit applies when a handler reads the body, with
[`into_bytes`](crate::Request::into_bytes), [`into_json`](crate::Request::into_json),
[`into_form`](crate::Request::into_form) or a multipart reader. A body over the limit gives an
error that turns into `413 Payload Too Large`. When the request says its size up front, in a
`Content-Length` header, the error comes before any of the body is read.
