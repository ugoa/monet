Sets how long a graceful stop waits before it stops whatever is left, 30 seconds by default.

On `SIGINT` or `SIGTERM`, such as from `Ctrl+C` or a container that stops, the server stops
accepting connections, lets the requests in flight finish, and waits for worker tasks and server
tasks. A second signal stops it right away. A signal that arrives before every worker has started
ends the process at once, since a graceful stop would wait for an app factory that may never
return.

[`shutdown_signal`](Server::shutdown_signal), [`disable_signal`](Server::disable_signal) and
[`control`](Server::control) change what starts the stop.
