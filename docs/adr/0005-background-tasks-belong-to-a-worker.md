# 5. Background tasks belong to a worker

- Status: Accepted
- Date: 2026-11-21

## Context

`tokio::spawn` and `spawn_local` require `'static` futures, so a task that needs state must own a
clone of it, and nothing waits for it when the server stops.

## Decision

- Tasks are spawned with `worker.spawn(task)`, where `worker: &Worker` is a state that the server
  adds to every worker after its factory returns. `Worker` has no public constructor, isn't `Clone`
  and holds an `Rc`, so it can't leave its worker. Spawning in the factory or off a worker thread
  is therefore impossible by construction.
- A task is a future, an async closure without arguments, or an async closure that borrows up to 23
  of the worker's states (see ADR 7).
- `Worker` owns the worker's task queue: the queued tasks, the loop's waker and the worker's state
  types. `spawn` checks the task's states when it is called, so that a missing state panics in the
  caller, not in the worker loop.
- The loop stores its waker before it starts the queued tasks, so that a task that queues another
  task while it runs wakes the loop. It takes the queue into a local first, so that the queue isn't
  borrowed while tasks start.
- Each task runs under `catch_unwind`: a panic is logged and does not take down the worker, as with
  a panic in a request.
- In the worker loop, the states are declared before the groups of running tasks and requests, so
  the groups are dropped first. Both borrow the states.
- A graceful shutdown waits for running and queued tasks, and the shutdown timeout drops them.
- A free function, `monet::spawn`, with a thread-local queue was used before. It needed runtime
  checks against spawning in the factory or off a worker thread, which this design removes.

## Consequences

- A function deep in the call stack needs a `&Worker` passed to it in order to spawn.
- A handler that takes `&Worker` can't be unit-tested without a running worker.
