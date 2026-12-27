Gives every request an id that makes it easy to follow through the logs.

Every line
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
