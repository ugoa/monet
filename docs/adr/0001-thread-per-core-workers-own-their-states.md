# 1. Thread-per-core workers own their states

- Status: Accepted
- Date: 2026-11-21

## Context

Most Rust web frameworks share application state across threads. axum requires it to be
`Clone + Send + Sync`, and actix-web wraps it in an `Arc`. Mutable state then needs a `Mutex` or an
atomic, even when the data never has to leave one core.

## Decision

- The server starts one worker per core, or fewer with `workers(n)`, and pins each worker to its
  core where the platform allows it. Each worker runs its own single-threaded runtime.
- The server factory runs once on each worker, inside that worker's runtime, so it can `.await`
  and create per-core resources. The factory must be `Send + Sync`, but the states that it builds
  may be `!Send`.
- `States` holds at most one value per type. Adding a type twice panics, and `merge` panics with a
  list of every type that both sides have. Several values of one type need newtypes.
- Handlers, middlewares and tasks borrow states as `&T`, and mutate them through `Cell` or
  `RefCell`. Response futures are boxed and `!Send`, so they can borrow from their handler and from
  the worker's states.
- Data that all workers share goes in an `Arc`, and a clone of it is added to each worker's
  states.
- `States` is a `HashMap` keyed by `TypeId` with an identity hasher, because a `TypeId` is already a
  hash. `TypeId` hashes itself with `write_u64`; the hasher's byte-wise `write` is only a fallback.

## Consequences

- Per-worker data needs no locks, and a state can hold an `Rc` or a connection bound to one core.
- Counters and caches are kept separately on each worker. Data shared across workers must be
  `Send + Sync`.
