# 12. One module per kind of thread

- Status: Accepted
- Date: 2026-11-21

## Decision

The crate's modules follow the thread-per-core structure:

- `server` holds the builder, startup and the threads.
- `acceptor` holds the accept thread.
- `worker` holds everything that runs on a worker thread: the worker loop, `Worker` and the forms
  of a task.
- `job` holds the server jobs, which run on the thread that calls `run`.
- `shutdown` holds `ShutdownHandle`, the server's signals and the handling of OS signals.
- `runtime` holds the code that differs between tokio and compio.

`worker` and `job` are private modules; the public types they define are re-exported from the
crate root, so that their internals aren't part of the public API.
