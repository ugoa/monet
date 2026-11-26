# 16. WebSockets

- Status: Accepted
- Date: 2026-11-26

## Decision

- WebSockets are behind the `ws` feature, which is off by default. They are built on
  async-tungstenite, which reads and writes through the `futures` I/O traits and needs no runtime
  of its own. A small adapter gives hyper's upgraded connection those traits, so one
  implementation serves both tokio and compio.
- `req.into_websocket()` checks the handshake and returns a `WebSocketUpgrade`, or an
  `UpgradeError` with its own status, like the other request methods. With the `ws` feature,
  `monet::Error` also wraps `UpgradeError`. It is `#[non_exhaustive]`, so the extra variant doesn't
  break a `match` in an app that turns the feature on. `on_upgrade(callback)` returns
  the `101 Switching Protocols` response, which the handler returns like any other.
- hyper puts its upgrade handle in the extensions of a request that asks for an upgrade. The worker
  moves that handle, together with a slot for the WebSocket task, into monet's extensions, so
  requests that don't ask for an upgrade pay nothing.
- The callback runs on the connection's own future, after hyper hands the connection over. It
  therefore runs on the worker that served the request and needn't be `Send`, but it must be
  `'static`, because the handler has returned by then. A panic in the callback is logged and ends
  only that connection.
- An open WebSocket counts as an open connection. A graceful stop waits for it until the shutdown
  timeout, and a forced stop drops it. monet doesn't close sockets itself, because only the
  callback knows how to end its conversation; a callback can wait for `shutdown.started()`.
- When the client starts the closing handshake, the `Close` message is returned only after the
  reply has been sent and the connection closed. As a server, tungstenite writes the reply without
  flushing the connection, because it expects the server to close it next. On compio, writes are
  buffered until they're flushed, so a callback that returned at once would lose the reply.

## Consequences

- The public API exposes tungstenite's `Message`, `CloseFrame`, `CloseCode` and `Error`, so a
  tungstenite upgrade with breaking changes is a breaking change for monet's `ws` module.
- tungstenite's default limits apply: 64 MiB for a message and 16 MiB for a frame. There is no way
  to change them yet.
- A socket's callback can't borrow states the way a handler or a job does; it clones what it needs.
- Only HTTP/1.1 upgrades are supported, because monet doesn't serve HTTP/2.
