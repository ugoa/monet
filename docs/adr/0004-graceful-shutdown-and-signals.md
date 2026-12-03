# 4. Graceful shutdown and signals

- Status: Accepted
- Date: 2026-11-21

## Context

A server must be able to stop without cutting off requests in flight, from a signal or from code,
and there must always be a way to stop it at once.

## Decision

- The server's `Control` holds three one-time signals: `ready`, `draining` and `forced`. Each one
  is an `AtomicBool` plus a shared oneshot receiver, so that any number of futures on any thread
  can wait for it, and checking it is cheap.
- `ShutdownHandle` wraps the `Control`. `start()` fires `draining` and wakes the accept thread.
  `force()` fires `forced` and then calls `start()`. `started()` resolves once `draining` has fired,
  so that long-running work can finish early. Every worker has a `ShutdownHandle` as a state, unless
  the factory added one itself, and `Server::shutdown_handle()` returns one before the server runs.
- A stop requested during startup takes effect once every worker has started. The accept thread
  checks `draining` before each wait, so that a stop requested before the poller existed isn't
  missed.
- When the accept thread stops, each worker's inbox closes and the worker drains. It stops reading
  its inbox, because a closed inbox would yield `None` again at once. Each connection gets hyper's
  graceful shutdown: an idle one closes at once, and a busy one finishes its request with
  `Connection: close`. The worker stops once it has no connections and no running or queued tasks,
  when the shutdown timeout (30 seconds by default) has passed, or at once when `forced` fires.
- SIGINT and SIGTERM are handled with `ctrlc` and its `termination` feature, which also catches
  SIGHUP on Unix. The handler is installed once per process and keeps a registry of running servers.
  The first signal starts a graceful shutdown of each server; a signal after that forces it. With
  no server running, the handler exits with code 130, as the default handler would.
- The handler is installed only after startup, so that a signal during startup ends the process as
  usual. The guard that keeps a server in the registry is held until every worker has stopped, so
  that a second signal can still force them.
- `disable_signals()` leaves signals to the app. `shutdown_signal(async_fn)` stops the server
  when its future resolves instead. It takes an async closure rather than a future, and calls it
  on a thread and runtime of its own, so the future is created where it runs. It therefore
  needn't be `Send`, which matters on compio, whose signal and timer futures aren't, and the
  runtime's signals are created inside the runtime that drives them. `run` fires `draining` when
  it ends, also when no worker was left, so that this thread ends too.
- `monet::signal(signum)` waits for a Unix signal on whichever runtime monet was built with.
  tokio and compio have different signal APIs, and an app can't tell which runtime monet picked,
  because features are unified across a workspace, so only monet can choose the right one. It
  takes the raw signal number, such as `libc::SIGHUP`, so that it doesn't need a type of its own.
- actix-web maps SIGINT to a forced stop and SIGTERM to a graceful one, and listens only for the
  first signal. monet escalates instead, so that every signal is graceful at first and a second one
  is a way out.

## Consequences

- Ctrl-C during development lets in-flight requests finish, and a second Ctrl-C stops at once.
- Tasks started directly on the runtime, such as with `tokio::spawn`, are not part of a graceful
  stop.
