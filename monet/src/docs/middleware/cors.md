Lets pages from other origins call the routes it wraps, following the CORS rules that browsers
apply.

Browsers block a page on `https://app.example.com` from reading responses of
`https://api.example.com`, unless the API says that the page's origin is allowed. `Cors` adds the
headers that say so, for the origins, methods and headers that you list:

```rust
use std::time::Duration;

use http::{Method, header};
use monet::{Cors, Request, Router, router::get};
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

# Preflight requests

Before a cross-origin call that goes beyond a simple `GET`, `HEAD` or `POST`, a browser asks for
permission with an `OPTIONS` request, called a preflight. `Cors` answers the preflight itself,
also on routes that have no `OPTIONS` handler, with a `204` that lists what is allowed, or a `403`
for an origin that isn't allowed. For the actual request, it adds the CORS headers to the route's
response. A request without an `Origin` header comes from outside a browser, and passes through
untouched.

# Order

Wrap `Cors` last, so that it runs before middleware such as authentication. A preflight never
carries credentials, and an authentication check that ran first would reject it.

# Credentials

[`allow_credentials`](Self::allow_credentials) lets the page send cookies and `Authorization`
headers. Browsers refuse that combined with "any origin", so setting both
[`allow_any_origin`](Self::allow_any_origin) and `allow_credentials` panics.
