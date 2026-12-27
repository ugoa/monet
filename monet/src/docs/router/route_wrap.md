Runs middleware around the handlers this route has so far, say a larger body limit for uploads.
Where it sits in the chain decides which methods go through it:

```rust
use monet::{Next, Request, Response, Router, middleware::BodyLimit, router::{get, post}};
# async fn upload(_req: Request) {}
# async fn list(_req: Request) {}
# async fn create(_req: Request) {}
# async fn require_login(req: Request, next: Next<'_>) -> Response { next.run(req).await }

let app = Router::new()
    .at("/upload", post(upload).wrap(BodyLimit(50 * 1024 * 1024)))
    // Anyone can read the posts, but creating one needs a login.
    .at("/posts", post(create).wrap(require_login).get(list));
```

To cover every method, call `wrap` last. The middleware then also runs before the default
`405 Method Not Allowed` for methods the route doesn't handle.
