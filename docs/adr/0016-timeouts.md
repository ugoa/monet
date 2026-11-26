# 16. Timeouts

- Status: Accepted
- Date: 2026-11-27

## Decision

- Each connection gives hyper a timer, so that hyper's limit on reading a request's headers
  applies. Without a timer, hyper ignores the limit, and a client that sends its headers slowly
  holds a connection forever. axum turns the same limit on, but doesn't let the app change it;
  `Server::header_read_timeout` does, and `None` turns it off.
- The limit defaults to 30 seconds, hyper's own default. hyper starts it whenever it waits for a
  request, so it also closes a kept-alive connection that stays idle that long. When it passes,
  hyper closes the connection without a response.
- On tokio, the timer is hyper-util's `TokioTimer`. On compio, it is a small timer around compio's
  `sleep`. hyper asks for sleeps that are `Send + Sync`, which compio's aren't, so each one is
  wrapped in a `SendWrapper`, like the connection's stream. That is safe, because a connection
  and its sleeps stay on the worker that serves them.
- A limit on a whole request is a middleware, `Timeout`, rather than a server setting, so that it
  can differ between routes. When it passes, the handler's future is dropped, which cancels the
  handler at its current `.await`; the handler runs on the same thread, so nothing needs to be
  stopped elsewhere. The limit covers reading the body, because handlers read it themselves.
- `Timeout` answers with `503 Service Unavailable` by default, rather than `408 Request Timeout`,
  which tells the client that it was too slow, while here the server was. `.status(..)` picks
  another one, such as `504 Gateway Timeout` for a route that waits on another service. The
  rejection is logged like any other 5xx.
