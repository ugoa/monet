Routes requests to handlers by path and HTTP method.

A [`Router`] holds a list of paths. [`Router::at`] gives each path a [`Route`], and the route then
picks a handler by the request's method. Routes are built with the functions in this module, such
as [`get`], [`post`] and [`delete`]:

```rust
use monet::{Request, Router, router::{delete, get}};
# async fn home(_req: Request) {}
# async fn list_posts(_req: Request) {}
# async fn create_post(_req: Request) {}
# async fn remove_post(_req: Request) {}

let app = Router::new()
    .at("/", get(home))
    .at("/posts", get(list_posts).post(create_post))
    .at("/posts/{id}", delete(remove_post));
```

[`Router`]'s methods cover the rest:

- [`at`](Router::at) adds a route at a path, with path parameters and one handler per method.
- [`nest`](Router::nest) mounts a router under a path prefix.
- [`merge`](Router::merge) combines the routes of two routers.
- [`serve_dir`](Router::serve_dir) serves the files of a directory, such as CSS and images.
- [`wrap`](Router::wrap) runs middleware around routes, and [`Route::wrap`] around a single one.
- [`fallback`](Router::fallback) answers paths that match no route.
