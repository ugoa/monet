# 11. `ServeDir` rules

- Status: Accepted
- Date: 2026-11-21

## Decision

- Each decoded segment of a request path must consist only of normal path components, which
  rejects `..`, roots and Windows prefixes such as `/foo/c:/bar`. This follows the fix for the same
  problem in tower-http.
- Opening a path that contains a NUL byte fails with `InvalidInput`, which is the only case in
  which it does. That case is reported as an invalid file name.
- A request for a directory is meant to serve its `index.html` only when appending `index.html` is
  turned on, and to be reported as not found otherwise.
- Responses carry `Last-Modified`, and the handler evaluates `If-Modified-Since` and
  `If-Unmodified-Since`.
- Only `GET` and `HEAD` are allowed; other methods get a 405, and a path that fails validation gets
  a 404.

## Consequences

- Today, every outcome other than a served file panics and closes the connection: a missing file,
  a directory without an index, a 304, a 412 and an invalid file name. This and the other known
  gaps are tracked as issue drafts in `docs/issues`: files are read into memory whole, range
  requests and precompressed files are not supported, and the conditional requests compare times
  imprecisely.
