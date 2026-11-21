# 2. Startup checks and the startup barrier

- Status: Accepted
- Date: 2026-11-21

## Context

A handler that asks for a state that its worker lacks would otherwise fail on its first request.
The accept thread must also not hand out connections before every worker can serve them, and a
worker that fails to start must not leave the others waiting forever.

## Decision

- `Server::bind` only stores the address. `run` resolves it once, before any worker starts, so that
  a bad address fails early.
- Handlers and middlewares declare the states that they need. The `async fn` forms do this
  automatically; a type that implements `Handler` or `Middleware` itself lists the states that it
  looks up in `need`.
- After its factory returns, each worker checks the router's needs against its states. If any are
  missing, it panics with one line per missing state and what needs it, followed by the states that
  it has. A middleware that wraps many routes is reported once. `Router::validate` runs the same
  check, for example in a test. `States::expect` can then panic only for lookups that were never
  declared.
- The startup barrier is a `std::sync::mpsc` channel. Each worker gets a clone of the sender, sends
  once when its checks pass, and drops its sender right away rather than at the end of its loop.
  The server drops its own sender once every worker has been spawned. The accept thread counts up
  to `n` messages; the iterator ends after `n` messages or once every sender is gone.
- Each worker drops its sender at once because, if one worker failed while another kept its
  sender, the channel would never disconnect. The accept thread would wait forever for the missing
  worker, and the other worker would wait forever for connections.
- If fewer than `n` workers report, the accept thread logs how many failed and forces a shutdown,
  since the workers that did start have nothing to finish. The failed worker's panic then reaches
  the caller of `run` through `thread::scope`.
- Once every worker has reported, the accept thread fires the `ready` signal, which `on_ready` jobs
  wait for (see ADR 6).

## Consequences

- A missing state, a bad address or a failing factory stops the server before it serves anything.
- Startup takes as long as the slowest worker's factory.
