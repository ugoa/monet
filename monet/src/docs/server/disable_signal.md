Stops handling `SIGINT` and `SIGTERM`, and leaves them to the rest of the process.

That helps in tests and in apps that handle signals themselves.
