Answers requests that the routes it wraps take too long to answer, with `503 Service Unavailable`
by default.

A time limit keeps requests from hanging forever on, say, a
slow database query or an external API that never replies:

```rust
use std::time::Duration;

use monet::{Request, Router, middleware::Timeout, router::get};
# async fn report(_req: Request) {}

let app = Router::new()
    .at("/report", get(report))
    .wrap(Timeout::new(Duration::from_secs(10)));
```

When time runs out, the handler and the middleware inside the `Timeout` are dropped, which cancels
them at whatever `.await` they're waiting on. Reading the request body counts toward the limit,
since handlers read the body themselves. For another status, such as `504 Gateway Timeout` in a
proxy, use [`status`](Timeout::status).
