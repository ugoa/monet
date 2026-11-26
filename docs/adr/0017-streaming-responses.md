# 17. Streaming responses

- Status: Accepted
- Date: 2026-11-27

## Decision

- `Body::from_stream` takes any fallible stream of chunks that convert into `Bytes`. Unlike axum's,
  the stream needn't be `Send`, because a body never leaves the worker that serves its
  connection. An error ends the body, so hyper closes the connection before the response is
  complete, and the client can tell that it was cut off.
- Server-sent events live in `monet::sse`, as `Sse` and `Event`. They need no extra dependency, so
  they aren't behind a feature. `Sse` takes a stream of `Event`s rather than of `Result`s: events
  are made by the app, which can turn a failure into an event or end the stream, so an error type
  would only add `Ok(..)` around every event.
- `Sse` isn't generic over its stream; `new` boxes it. A handler with states that returned
  `Sse<impl Stream<..>>` would need `+ use<>`, because Rust 2024 ties a returned `impl Trait` to
  the borrows of the function's parameters, and a handler's response can't depend on the borrow
  of its states. Returning plain `Sse` keeps that out of user code, and lets branches of one
  handler return different streams, for the cost of one allocation per stream.
- An `Event` writes its fields as they are added. `data` and `comment` split text at line breaks
  into one field per line, as the format requires. A line break in an event's name or ID can't be
  sent, and panics, like other programming errors; a panic while the response streams only ends
  that connection.
- `keep_alive(interval)` takes only the interval, and sends an empty comment. A custom keep-alive
  text or event was left out, because a comment is what clients and proxies expect.
- An `Sse` response ends when the server starts a graceful stop. An open page would otherwise keep
  every stop waiting until the shutdown timeout. Ending the stream costs nothing, because
  `EventSource` reconnects by itself and sends `Last-Event-ID`. Each worker thread records its
  server's shutdown in a thread-local when it starts, and `Sse` reads it when it becomes a
  response, so handlers don't need to pass a `ShutdownHandle`. Outside a worker, such as in a
  test, the stream simply doesn't end early.
- A body from `Body::from_stream` isn't ended at a stop, because a client can't tell a body that
  was cut short at a chunk boundary from a complete one. It keeps the stop waiting until the
  shutdown timeout, like any unfinished response.
