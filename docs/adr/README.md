# Architecture decision records

Each record documents a decision that the code can't show by itself. Add a record with the
next number when making such a decision, and mark a record as superseded rather than
deleting it.

- [1. Thread-per-core workers own their states](0001-thread-per-core-workers-own-their-states.md)
- [2. Startup checks and the startup barrier](0002-startup-checks-and-the-startup-barrier.md)
- [3. One accept thread with round-robin dispatch](0003-one-accept-thread-with-round-robin-dispatch.md)
- [4. Graceful shutdown and signals](0004-graceful-shutdown-and-signals.md)
- [5. Background tasks belong to a worker](0005-background-tasks-belong-to-a-worker.md)
- [6. Server jobs run on the thread that calls `run`](0006-server-jobs-run-on-the-calling-thread.md)
- [7. Marker traits for the forms of handlers, middlewares, tasks, server jobs and factories](0007-marker-traits-for-handler-middleware-and-job-forms.md)
- [8. compio wins when both runtime features are enabled](0008-compio-wins-when-both-runtimes-are-enabled.md)
- [9. Routing rules](0009-routing-rules.md)
- [10. Request extensions and path parameters](0010-request-extensions-and-path-parameters.md)
- [11. `ServeDir` rules](0011-serve-dir-rules.md)
- [12. One module per kind of thread](0012-one-module-per-kind-of-thread.md)
- [13. Signal tests run in a test binary of their own](0013-signal-tests-run-in-their-own-binary.md)
- [14. Request errors](0014-request-errors.md)
- [15. WebSockets](0015-websockets.md)
- [16. Timeouts](0016-timeouts.md)
- [17. Streaming responses](0017-streaming-responses.md)
