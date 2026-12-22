# Changelog

# 0.5.0
- **added** request level `tracing` span. Turn it off with the log filter `monet::span=off`.
- **added** `Route::wrap` register middleware around the Method handlers of one route.
- **fixed** the log line of a handler panic no longer contains whole query for sequrity.
- **removed** `Default` impl for `Route`. Route initiation will be private.

# 0.4.1
- **added** `monet::http` re-exports the `http` crate.
