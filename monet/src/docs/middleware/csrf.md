Refuses requests that pages on other sites send in the name of a logged-in user, an attack called
cross-site request forgery.

A browser adds a site's cookies to every request to that site, even when a form or script on
another site sent it. So a page on `https://evil.example` can post a form to an app's `/transfer`
route, and the handler sees a valid session. CORS doesn't help here: it only stops the page from
reading the response, and by then the handler has already run.

`Csrf` checks where a request comes from with two headers that browsers set and scripts can't
change, so there's no need for tokens in forms:

```rust
use monet::{Request, Router, middleware::Csrf, router::post};
async fn transfer(_req: Request) {}

let app = Router::new()
    .at("/transfer", post(transfer))
    .wrap(Csrf::new());
```

- `GET`, `HEAD` and `OPTIONS` requests always pass, so these handlers must not change data.
- `Sec-Fetch-Site`, which current browsers send, must be `same-origin` or `none`. `none` means the
  user typed the address or used a bookmark.
- A browser that doesn't send it still sends `Origin`, whose host must match the request's `Host`.
- A request with neither header doesn't come from a browser, but from something like `curl` or
  another server, and it passes. It carries no user's cookies unless the client adds them itself.

Everything else gets `403 Forbidden`. To trust pages on other origins of the same app, such as a
frontend on `https://app.example.com`, list them in [`allow_origins`](Csrf::allow_origins). A
frontend that calls the API with cookies usually needs the same list in [`Cors`](crate::middleware::Cors) too, which then
answers its preflight requests.

Routes that other sites need to call, such as webhooks, belong outside the `Csrf`: add them after
the `wrap`, or wrap only the routes that need it with
[`Route::wrap`](crate::router::Route::wrap). The check compares `Origin` with `Host`, so a proxy in
front of the server has to pass `Host` on unchanged. A WebSocket handshake is a `GET`, so it isn't
checked, and a WebSocket route that relies on cookies has to check `Origin` itself.
