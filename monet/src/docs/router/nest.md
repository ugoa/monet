Mounts `other` under `prefix`, so all of its paths start with that prefix.

It's the usual way to give each part of an app its own router:

```rust
use monet::{Request, Router, router::get};
# async fn list(_req: Request) {}
# async fn show(_req: Request) {}

let users = Router::new()
    .at("/", get(list))
    .at("/{id}", get(show));

// GET /users and GET /users/{id}
let app = Router::new().nest("/users", users);
```

Middleware that the inner router wrapped around its routes stays with them. The prefix can also
capture values like any other path, as in `/teams/{team}`.

If the inner router has a [fallback](Router::fallback), it answers every path under the prefix that
matches none of its routes. Without one, those paths get the outer router's `404`, along with any
middleware the outer router wraps around it.

`nest` panics if the prefix doesn't start with `/`, is `/` alone, or contains a `{*rest}` segment,
and if a path of the inner router, once prefixed, conflicts with a path that is already there.
