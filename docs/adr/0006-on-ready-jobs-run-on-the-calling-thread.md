# 6. `on_ready` jobs run on the thread that calls `run`

- Status: Accepted
- Date: 2026-11-21

## Context

Some work runs once per server rather than once per worker, such as announcing the server or
sending a heartbeat. It should start only when the server serves, take part in a graceful
shutdown, and have as few constraints as possible.

## Decision

- `Server::on_ready(job)` registers a job: a future, an async closure without arguments, or one
  that takes the server's `&ShutdownHandle`.
- The jobs run on the thread that calls `run`, in a runtime of the selected kind. When there are
  jobs, the accept thread moves to a thread of its own, so that a job that blocks its thread doesn't
  stop the server from accepting. Without jobs, `run` starts no extra thread.
- The jobs start once the `ready` signal fires. A stop requested before or during startup fires
  both `ready` and `draining`, so the jobs check `draining` afterwards and never start in that case.
- A graceful shutdown waits for the jobs until the timeout, and `force()` drops them at once. A
  panicking job is logged. `run` returns once the workers, the accept thread and the jobs are all
  done.
- The builder keeps each job with its own type, in a nested tuple `(B, Ready<J, K>)`, so that a
  server is `Send` exactly when its jobs are. The marker is held as `PhantomData<fn() -> K>`, which
  keeps it out of the auto traits.
- The jobs needn't be `Send` or `'static`. They run only inside `run`, which returns only once they
  are done or dropped, so a job can borrow the caller's locals, and the borrow checker verifies it.
- A job can't borrow the workers' states: there is one copy per worker, on other threads. Data is
  shared through an `Arc` instead.
- Rejected alternatives: a dedicated thread for the jobs, which forces them to be `Send`; an
  awaitable `serve()` that users join with their own jobs, which leaves the shutdown handling to
  them; and a standalone job registry that `run` finds by itself, which would be a hidden global.

## Consequences

- `Server` has a fourth type parameter for its jobs.
- Per-worker long-running jobs at startup are not covered; they would need a separate hook.
