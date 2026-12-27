Creates a server for an app factory.

The factory is a closure that returns the app's [`Router`](crate::Router), or the router together
with its [`State`](crate::State) as `(router, state)`. Each worker calls the factory once when it
starts, so every worker has a router and a state of its own, and handlers never wait on each other
for a lock. The factory can be an async closure too, for an app that has to connect to something
before it serves requests:

```rust,no_run
use monet::{Request, Router, Server, State, router::get};

struct Greeting(&'static str);

async fn hello(_req: Request, greeting: &Greeting) -> &'static str {
    greeting.0
}

Server::new(|| {
    let router = Router::new().at("/", get(hello));
    (router, State::new().add(Greeting("Hello, world!")))
})
.bind("127.0.0.1:3000")
.run();
```
