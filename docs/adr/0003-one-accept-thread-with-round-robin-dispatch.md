# 3. One accept thread with round-robin dispatch

- Status: Accepted
- Date: 2026-11-21

## Context

Workers run single-threaded runtimes, so something has to accept connections and spread them
across the workers, and a stop request must be able to interrupt it.

## Decision

- One accept thread owns the listener. The listener is non-blocking and registered with a
  `polling::Poller`. The poller reports an event only once, so the listener is re-armed with
  `modify` after each event.
- The poller is stored in the server's `Control`, so that a stop request can wake it with
  `Poller::notify`. A wake-up from a stop request has no event for the listener.
- The thread accepts until `WouldBlock`. On an accept error, such as running out of file
  descriptors, it logs the error and sleeps for 500 ms so that some can be freed, rather than spin.
- Connections go to the workers in turn, over unbounded channels. There is no connection limit, to
  keep the design simple. A worker whose channel is closed has stopped: it is removed, and the next
  worker takes its place. Once no worker is left, the accept thread stops.
- Dropping the accept thread's senders closes every worker's inbox, and that is how the workers
  learn that they should drain.
- `Poller::add` is `unsafe` because the listener must be removed from the poller before it is
  closed. The code removes it before dropping it, and the `// SAFETY:` comment next to the call
  says so (see ADR 14).
- The accept thread is the thread that calls `run`, unless there are `on_ready` jobs, in which case
  it runs on a thread of its own (see ADR 6).

## Consequences

- Accepting is a single thread, which is enough for HTTP/1 workloads, and stopping it needs no
  timeouts.
