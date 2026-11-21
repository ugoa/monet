# 13. Signal tests run in a test binary of their own

- Status: Accepted
- Date: 2026-11-21

## Decision

- The tests that send SIGINT and SIGTERM live in `monet/tests/signals.rs`. Each integration test
  file is a separate process, so the signals reach no other test's server, and the process-wide
  signal handler is installed only there. Every other server test calls `disable_signals()`.
- The signal test waits for a response before it sends a signal. A response means that the accept
  thread is past startup, and the signal handler is installed only then.
- Each server test listens on a port of its own, so the tests can run in parallel.
