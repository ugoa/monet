Lets pages from other origins call the routes it wraps, following the CORS rules that browsers
apply.

Browsers won't let a page on `https://app.example.com` read responses from
`https://api.example.com` unless the API says the page's origin is allowed. `Cors` adds the
headers that say so, for the origins, methods and headers it's given:

```rust
use std::time::Duration;

use monet::http::{Method, header};
use monet::{Request, Router, middleware::Cors, router::get};
async fn items(_req: Request) {}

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

Before a cross-origin call that goes beyond a simple `GET`, `HEAD` or `POST`, a browser first asks
for permission with an `OPTIONS` request, called a preflight. `Cors` answers the preflight itself,
even on routes with no `OPTIONS` handler: a `204` that lists what's allowed, or a `403` for an
origin that isn't. For the actual request, it adds the CORS headers to the route's response. A
request without an `Origin` header doesn't come from a browser, so it passes through untouched.

Wrap `Cors` last, so it runs before middleware such as authentication. A preflight never carries
credentials, so an authentication check that runs first would reject it.

# Credentials

[`allow_credentials`](Cors::allow_credentials) lets the page send cookies and `Authorization`
headers. Browsers don't accept that together with "any origin", so setting both
[`allow_any_origin`](Cors::allow_any_origin) and `allow_credentials` panics.
