Sets how long a client may take to send the headers of a request, 30 seconds by default.

A slower client, whether by accident or to hold connections open, is disconnected without a
response. The clock also runs while a kept-alive connection waits for its next request, so idle
connections get closed after that time too. `None` turns the limit off. On a
[`bind_tls`](Server::bind_tls) listener, the limit covers the TLS handshake as well. An HTTP/2
connection, which sends its requests side by side, is closed once it has had no request in flight
for that long, and a request that takes longer keeps it open.
