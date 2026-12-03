# 15. WebSockets

- Status: Accepted
- Date: 2026-11-26

## Decision

- WebSockets are behind the `ws` feature, which is off by default. They are built on
  async-tungstenite, which reads and writes through the `futures` I/O traits and needs no runtime
  of its own. A small adapter gives hyper's upgraded connection those traits, so one
  implementation serves both tokio and compio.
- `req.into_websocket()` checks the handshake and returns a `WebSocketUpgrade`, or an
  `UpgradeError` with its own status, like the other request methods. It implements `Rejection`,
  and `find_rejection` finds it, with the `Sec-WebSocket-Version` header of its response kept.
  `on_upgrade(callback)` returns
  the `101 Switching Protocols` response, which the handler returns like any other.
- hyper puts its upgrade handle in the extensions of a request that asks for an upgrade, and the
  handle stays in the request's `hyper_extensions`. Only such a request also gets a slot for the
  WebSocket task, in monet's own extensions, because the slot isn't `Send`. Requests that don't
  ask for an upgrade pay nothing.
- The callback runs on the connection's own future, after hyper hands the connection over. It
  therefore runs on the worker that served the request and needn't be `Send`, but it must be
  `'static`, because the handler has returned by then. A panic in the callback is logged and ends
  only that connection.
- The callback takes the socket, then up to 23 of the worker's states, as `&T`, the way handlers
  and tasks get them. The states outlive every connection, so the callback can borrow them even
  though it outlives the handler. Missing states make the handler panic, and so answer with a
  `500`, before the `101` is sent. Because one method accepts callbacks of several shapes, Rust
  can't infer their parameter types, so every parameter's type is written out, the socket's too:
  `async |socket: WebSocket| ..`. One method for every shape was preferred over a shorter
  callback without states beside a second method with them.
- An open WebSocket counts as an open connection. A graceful stop waits for it until the shutdown
  timeout, and a forced stop drops it. monet doesn't close sockets itself, because only the
  callback knows how to end its conversation. `socket.server_stopping()` tells it when to, and
  `socket.close()` waits for the client to finish the closing handshake.
- A message, and a frame, may be up to 2 MiB by default, the same as a request body, rather than
  tungstenite's 64 MiB. Browsers usually send a message as one frame, so one setting covers both.
- A larger message ends the socket, because the stream can't be read after the error. monet
  sends a `Close` with code 1009 (message too big) and closes the connection without waiting for
  the client's reply, as RFC 6455 does when it fails a connection. The callback gets the error
  afterwards, so the client learns why even when the callback stops reading at the first error.
- `keepalive(interval)` is off by default. When on, the socket pings the client at each interval
  and ends with a `TimedOut` error if nothing arrived since the last ping. It runs inside the
  socket's `Stream`, so it needs no task of its own, but it only works while the socket is read.
- `allowed_origins` is opt-in, because only the app knows its origins. A handshake without
  `Origin` is allowed, because only browsers are exposed to cross-site requests, and they always
  send it.
- When the client starts the closing handshake, the `Close` message is returned only after the
  reply has been sent and the connection closed. As a server, tungstenite writes the reply without
  flushing the connection, because it expects the server to close it next. On compio, writes are
  buffered until they're flushed, so a callback that returned at once would lose the reply.

## Consequences

- Only HTTP/1.1 upgrades are supported, because monet doesn't serve HTTP/2.
