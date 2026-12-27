Returns a [`Control`](crate::Control) that starts a graceful shutdown, or an immediate one, from
any thread:

```rust,no_run
use monet::{Router, Server};

let server = Server::new(Router::new).bind("127.0.0.1:3000");
let control = server.control();
std::thread::spawn(move || {
    // stop once a deploy script asks for it
    control.trigger_shutdown();
});
server.run();
```

See [`shutdown_timeout`](Server::shutdown_timeout) for what a graceful stop does.
