# 5. Background jobs belong to a worker

- Status: Accepted
- Date: 2026-11-21

## Context

`tokio::spawn` and `spawn_local` require `'static` futures, so a task that needs state must own a
clone of it, and nothing waits for it when the server stops.

## Decision

- Jobs are spawned with `worker.spawn(job)`, where `worker: &Worker` is a state that the server adds
  to every worker after its factory returns. `Worker` has no public constructor, isn't `Clone` and
  holds an `Rc`, so it can't leave its worker. Spawning in the factory or off a worker thread is
  therefore impossible by construction.
- A job is a future, an async closure without arguments, or an async closure that borrows up to 16
  of the worker's states (see ADR 7).
- `Worker` owns the worker's job queue: the queued jobs, the loop's waker and the worker's state
  types. `spawn` checks the job's states when it is called, so that a missing state panics in the
  caller, not in the worker loop.
- The loop stores its waker before it starts the queued jobs, so that a job that queues another job
  while it runs wakes the loop. It takes the queue into a local first, so that the queue isn't
  borrowed while jobs start.
- Each job runs under `catch_unwind`: a panic is logged and does not take down the worker, as with
  a panic in a request.
- In the worker loop, the states are declared before the groups of running jobs and requests, so
  the groups are dropped first. Both borrow the states.
- A graceful shutdown waits for running and queued jobs, and the shutdown timeout drops them.
- A free function, `monet::spawn`, with a thread-local queue was used before. It needed runtime
  checks against spawning in the factory or off a worker thread, which this design removes.

## Consequences

- A function deep in the call stack needs a `&Worker` passed to it in order to spawn.
- A handler that takes `&Worker` can't be unit-tested without a running worker.
