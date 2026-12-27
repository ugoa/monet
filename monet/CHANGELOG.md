# Changelog

# 0.6.1
- **changed** document enhancement

# 0.6.0
- **added** `Csrf` middleware refuses requests that pages on other sites send in a logged-in user's
  name, from the `Sec-Fetch-Site` and `Origin` headers.
- **added** `RequestId` middleware gives each request an id in `x-request-id`, records it in the
  request span as `request_id`, and sends it back in the response.

# 0.5.0
- **added** request level `tracing` span. Turn it off with the log filter `monet::span=off`.
- **added** `Server::max_header_size` limits the size of a request's headers, for HTTP/1.1 and HTTP/2.
- **added** `Server::http2_keep_alive` pings HTTP/2 clients, every 60 seconds by default, and
  disconnects one that doesn't answer.
- **added** `Route::wrap` register middleware around the Method handlers of one route.
- **fixed** the log line of a handler panic no longer contains whole query for sequrity.
- **removed** `Default` impl for `Route`. Route initiation will be private.

# 0.4.1
- **added** `monet::http` re-exports the `http` crate.
