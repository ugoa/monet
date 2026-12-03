# 2. The startup barrier

- Status: Accepted
- Date: 2026-11-21

## Context

The accept thread must not hand out connections before every worker can serve them, and a worker
that fails to start must not leave the others waiting forever.

## Decision

- `Server::bind` only stores the address. `run` resolves it once, before any worker starts, so that
  a bad address fails early.
- States aren't checked at startup. A handler or middleware that asks for a state that its worker
  lacks panics in `States::expect` when it runs, so its request gets a `500`, and the log names the
  missing type and the states that the worker has. A startup check needed every handler and
  middleware to declare its states, which a type that implements `Handler` or `Middleware` itself
  had to keep in step with its lookups by hand, and it still missed states that are looked up while
  a request runs, such as the `View` that `render!` uses.
- The startup barrier is a `std::sync::mpsc` channel. Each worker gets a clone of the sender, sends
  once when its factory has returned, and drops its sender right away rather than at the end of its
  loop. The server drops its own sender once every worker has been spawned. The accept thread
  counts up to `n` messages; the iterator ends after `n` messages or once every sender is gone.
- Each worker drops its sender at once because, if one worker failed while another kept its
  sender, the channel would never disconnect. The accept thread would wait forever for the missing
  worker, and the other worker would wait forever for connections.
- If fewer than `n` workers report, the accept thread logs how many failed and forces a shutdown,
  since the workers that did start have nothing to finish. The failed worker's panic then reaches
  the caller of `run` through `thread::scope`.
- Once every worker has reported, the accept thread fires the `ready` signal, which server jobs
  wait for (see ADR 6).

## Consequences

- A bad address or a failing factory stops the server before it serves anything.
- A missing state shows up only when a request needs it, so each route needs a test or a request
  to find it.
- Startup takes as long as the slowest worker's factory.
