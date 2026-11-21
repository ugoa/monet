# 9. Routing rules

- Status: Accepted
- Date: 2026-11-21

## Decision

- A `HEAD` request with no `HEAD` handler is served by the route's `GET` handler.
- `wrap(middleware)` wraps the routes added so far. Each call adds an outer layer, so the last
  middleware runs first. Routes added later, `any` handlers and the `catch` fallback are not
  wrapped.
- `merge` keeps the fallback of whichever router has one, and panics if both have one.
- `nest(prefix, router)` joins the prefix and each inner path. If the prefix ends with `/`, the
  leading slashes of the inner path are dropped, and an inner path of `/` maps to the prefix itself.
- The prefix-stripping middleware compares the prefix and the path segment by segment. A `{param}`
  segment in the prefix matches any path segment. A prefix that ends with `/` matches when the path
  continues after it. A prefix with more segments than the path doesn't match. A match always ends
  at a segment boundary, so the cut always falls on a character boundary and `split_at` can't panic.
- `Layers` implements `Clone` by hand, because deriving it would require its type parameter to be
  `Clone`.
- The report of missing states lists each problem once, even when a middleware wraps many routes.

## Consequences

- A request that matches no route, or a method that the route doesn't handle, currently panics and
  closes the connection; see the issue drafts in `docs/issues`.
