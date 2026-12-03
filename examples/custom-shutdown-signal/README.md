# Custom Shutdown Signal

The server chooses its own stop triggers with `shutdown_signal`: SIGTERM, SIGHUP, or an uptime
limit of 10 minutes. Each one stops the server gracefully. monet then leaves SIGINT alone, so
Ctrl-C still ends the process at once.

`monet::signal` waits for a signal on whichever runtime monet uses, so the example is the same on
tokio and compio.

## Usage

```sh
cargo run -p custom-shutdown-signal
# or on compio
cargo run -p custom-shutdown-signal --features compio
```

The server prints its pid and listens on `127.0.0.1:9527`.

## Try it

```sh
curl 127.0.0.1:9527/slow &  # a 5s request, then within 5s:
kill -HUP <pid>             # the request still gets its answer, then the server stops
```
