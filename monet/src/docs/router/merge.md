Adds the routes of `other` to this router, which is handy for putting an app together from
routers that each cover their own paths:

```rust
use monet::{Request, Router, router::get};
# async fn list_users(_req: Request) {}
# async fn list_teams(_req: Request) {}

let users = Router::new().at("/users", get(list_users));
let teams = Router::new().at("/teams", get(list_teams));

// GET /users and GET /teams
let app = Router::new().merge(users).merge(teams);
```

Each route keeps the middleware its own router wrapped around it. If both routers have a route at
the same path, their methods end up in one route.

Only one of the two routers can have a [fallback](Router::fallback), and the merged router keeps it,
along with its middleware. If neither has one, the merged router starts over with a plain `404`
for unknown paths. That's why middleware for the whole app belongs after the last `merge`, as
[`wrap`](Router::wrap) explains.

`merge` panics if both routers have a fallback, or if both have a handler for the same method on
the same path.
