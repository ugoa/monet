Answers a request that the routes it wraps take too long to answer, with
`503 Service Unavailable` by default.

A time limit protects the server from requests that hang, such as a slow database query or an
external API that never replies:

```rust
use std::time::Duration;

use monet::{Request, Router, Timeout, router::get};
# async fn report(_req: Request) {}

let app = Router::new()
    .at("/report", get(report))
    .wrap(Timeout::new(Duration::from_secs(10)));
```

When the limit is reached, the handler and the middleware inside the `Timeout` are dropped, which
cancels them at the `.await` they are waiting on. The limit includes reading the request body,
because handlers read the body themselves. [`status`](Self::status) picks another status for the
response, such as `504 Gateway Timeout` for a proxy.
