Runs a task alongside the server, once every worker has started.

A server task is a future, an async closure without arguments, or one that takes the server's
`&Control` to find out when the server stops. It's meant for work that belongs to the whole server,
such as a cleanup loop or a message once the server is ready:

```rust,no_run
use monet::{Control, Router, Server};

async fn cleanup(control: &Control) {
    control.shutdown_triggered().await;
    println!("cleaning up before the server stops");
}

Server::new(Router::new)
    .bind("127.0.0.1:3000")
    .spawn(async || println!("the server is ready"))
    .spawn(cleanup)
    .run();
```

Server tasks run on the thread that calls `run`, so they don't need to be `Send` or `'static`, and
a graceful stop waits for them. Work that belongs to a single request, such as sending an email
after a signup, goes in [`Worker::spawn`](crate::Worker::spawn) in the handler instead, which runs
the task on that request's worker.
