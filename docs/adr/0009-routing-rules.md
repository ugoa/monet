# 9. Routing rules

- Status: Accepted
- Date: 2026-11-21

## Decision

- A `HEAD` request with no `HEAD` handler is served by the route's `GET` handler.
- `wrap(middleware)` wraps the routes added so far. Each call adds an outer layer, so the last middleware runs first. Routes added later
 - `merge` keeps the fallback of whichever router has one, and panics if both have one.
- `nest(prefix, router)` joins the prefix and each inner path. If the prefix ends with `/`, the
  leading slashes of the inner path are dropped. Otherwise, an inner path of `/` maps to the prefix
  itself. Two things map to both forms of the prefix, such as `/api` and `/api/`: the root of a
  directory mounted with `serve_dir("/", ..)`, and the inner router's fallback. A real route at
  either form still wins over the fallback.
- Trailing slashes are significant: a route answers at the one URL it is registered at, and
  `/admin/` doesn't reach a route at `/admin`.
- The router never rewrites the request URI, so a handler under a nested router sees the full
  path. `serve_dir` takes its file path from the matched tail instead of stripping its prefix.
- A route with no handler and no fallback for the request method answers 405 with an `Allow`
  header, as RFC 9110 §15.5.6 requires. The header lists the route's methods in a fixed order and
  includes `HEAD` whenever the route has `GET`.
- `Layers` implements `Clone` by hand, because deriving it would require its type parameter to be
  `Clone`.
- The report of missing states lists each problem once, even when a middleware wraps many routes.

