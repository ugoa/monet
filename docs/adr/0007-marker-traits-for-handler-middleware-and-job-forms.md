# 7. Marker traits for the forms of handlers, middlewares, tasks, server jobs and factories

- Status: Accepted
- Date: 2026-11-21

## Context

Users write handlers, middlewares, tasks, server jobs and factories as plain `async fn`s and
closures with different signatures. Blanket implementations of one trait for every signature
would overlap.

## Decision

- Registration goes through traits with a marker type parameter: `IntoHandler<M>`,
  `IntoMiddleware<M>`, `IntoTask<M>`, `ServerJob<K>` and `AppFactory<M>`. Each signature gets its
  own marker, so the implementations don't overlap, and the marker is always inferred. These traits
  and markers are `#[doc(hidden)]` and not re-exported from the crate root.
- A handler takes the request first, and then up to 23 states as `&T`, in any order, because a
  state is found by its type. A middleware takes the request, then `next`, then its states. One
  adapter type serves every arity, and the tuple of state types tells the implementations apart.
- Each trait has a `diagnostic::on_unimplemented` message that lists the accepted forms. Bounds
  that use these traits are placed on the method rather than the `impl` block, such as `A:
  IsBound` on `run` and `J: ServerJob<K>` on `job`, so that rustc reports the custom message
  instead of "the method exists but its trait bounds were not satisfied".

## Consequences

- Users never name the traits, but they appear in rustdoc signatures and in compiler errors.
