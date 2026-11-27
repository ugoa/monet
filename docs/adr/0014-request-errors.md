# 14. Request errors

- Status: Accepted
- Date: 2026-11-24

## Decision

- Each request method returns its own error type: `path` returns `PathError`, `query_params`
  returns `QueryError`, `into_form` returns `FormError`, `into_json` returns `JsonError`, and
  `into_bytes` returns `BytesError`. A `match` then covers only the ways that one method can fail.
  The types are `#[non_exhaustive]`, so a new variant doesn't break an app's `match`.
- Each error has `status()`, and its `Display` text is the body of the response that it converts
  into. An app can therefore build its own error format, such as JSON, without repeating monet's
  mapping from errors to statuses. Every request error implements the sealed `Rejection` trait,
  which names "any of monet's request errors" in a bound, so one `impl<E: Rejection> From<E>`
  converts all of them into the app's error with `?`. A trait needs no enum with a variant for
  each error type, and covers the error types behind features, and any that are added later.
- `?` can also turn a request error into a general error, such as `anyhow::Error` or
  `Box<dyn Error>`, through their blanket `From` impls. The error's type, and so its status, is
  then hidden, and a catch-all app error would answer a client's mistake with a 500.
  `find_rejection(&dyn Error)` walks the error and its `source()` chain, downcasts each one to
  monet's error types, and returns the first match's own response. It finds the error even behind
  context that the app added, and returns `None` for an error that monet didn't produce.
- `ErrorResponse` holds a finished response and converts from anything that implements
  `IntoResponse`. With `monet::response::Result<T>`, whose error defaults to `ErrorResponse`, one
  handler can use `?` on monet's errors, a `StatusCode` and the app's own errors. `ErrorResponse`
  itself doesn't implement `IntoResponse`, because that would conflict with its blanket `From`; it
  is returned through `Result`.
- The statuses are as follows:
  - a missing or wrong `Content-Type` gives a 415;
  - JSON that doesn't parse gives a 400;
  - a JSON or form body that parses but doesn't fit the target type gives a 422;
  - a form in the query string of a `GET` request, or a query string that fails to deserialize,
    gives a 400, because it is part of the URL;
  - a body that can't be read gives a 400, and a body over the limit gives a 413;
  - path parameters follow the rules for path parameters.
- `into_bytes`, and so `into_json` and `into_form`, read at most 2 MiB by default. The
  `BodyLimit(n)` middleware stores another limit in the request's extensions for the routes it
  wraps. A body whose declared length is over the limit is rejected before any of it is read, and a
  body without a declared length is cut off as soon as it passes the limit. A worker therefore
  never buffers more than the limit for one request.
- Every rejection is plain text, with `Content-Type: text/plain; charset=utf-8`, and is logged in
  one place under the `monet::rejection` target. A 4xx is the client's mistake and is logged at
  `TRACE`, so production logs stay quiet. A 5xx is a bug in the app and is logged at `ERROR`.
- The worker catches a panic in any handler or middleware and answers with an empty 500, logging
  the panic message with the request's method and URI. The connection stays open, because the
  panic doesn't affect the connection's state.

## Consequences

- Rust's default panic hook still prints a panic to stderr, next to the `tracing` event.
- A route that has some path parameters, but not one that the handler's type needs, still gives a
  400 rather than a 500.
