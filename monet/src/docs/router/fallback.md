Sets the handler for paths that match no route, in place of the default `404`.

It's a regular handler, so it can take states and return any response. A single-page app,
for example, can use one to send its `index.html` for every path the browser handles itself:

```rust
use monet::{Html, Request, Router, router::get};
# async fn api_status(_req: Request) {}

async fn app_shell(_req: Request) -> Html<&'static str> {
    Html("<!doctype html><div id=\"app\"></div>")
}

let app = Router::new()
    .at("/api/status", get(api_status))
    .fallback(app_shell);
```

The fallback only covers unknown paths. A path that exists but doesn't handle the request's method
still gets `405 Method Not Allowed`. Middleware wrapped after `fallback` runs around it as well,
and a nested router's fallback answers the unknown paths under its prefix.

`fallback` panics if the router already has one.
