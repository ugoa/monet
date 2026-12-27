Stops the server gracefully when an async closure or `async fn` returns, in place of `SIGINT` and
`SIGTERM`.

It runs on a thread of its own, inside that thread's runtime, so its future doesn't need to be
`Send`, and it can use the runtime's signal and timer futures. See
[`shutdown_timeout`](Server::shutdown_timeout) for what a graceful stop does.
