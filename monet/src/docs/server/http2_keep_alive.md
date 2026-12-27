Sets how often the server pings an HTTP/2 client, 60 seconds by default. It needs the `http2`
feature.

A client that sends nothing, not even the answer to the ping, before the same time passes again is
disconnected, and its handlers are dropped. This catches clients that went away without closing the
connection while a request is in flight, such as a phone that lost its network during a quiet gRPC
stream. `None` turns the pings off.
