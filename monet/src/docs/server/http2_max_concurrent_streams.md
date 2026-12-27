Sets how many requests one HTTP/2 connection may have in flight at once, 200 by default. It needs
the `http2` feature.

The server tells each client the limit, and a client at the limit waits for one request to finish
before it sends the next. All the requests of a connection run on one worker, so a lower limit
keeps one busy client from crowding out the worker's other connections.
