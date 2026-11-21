# 10. Request extensions and path parameters

- Status: Accepted
- Date: 2026-11-21

## Decision

- monet uses its own request `Parts` and `Extensions` instead of `http`'s, because
  `http::Extensions` requires its values to be `Clone + Send + Sync`. monet's extensions are a
  per-request type map whose values needn't be `Clone`, `Send` or `Sync`, such as an `Rc`.
  Extensions are for data that lives for one request; application state is passed to handlers as
  `&T` instead.
- Path parameters are stored as key and value pairs. `req.path::<T>()` encodes them as a URL-encoded
  form and deserializes that with serde. For the route `/user/{id}/{name}` and the path
  `/user/23/david`, the pairs become `id=23&name=david` and then `T { id: 23, name: "david" }`.
- A parameter that isn't valid UTF-8 after percent-decoding is recorded as an error, which
  extracting the path parameters reports. Nested routers add their parameters to those already
  recorded.

## Consequences

- Path parameters support the same types as form bodies, through one code path.
