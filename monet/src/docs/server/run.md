Starts the server, and blocks the calling thread until the server has stopped.

A server with nothing to listen on doesn't even compile, because only the `bind` methods make
`run` available.
