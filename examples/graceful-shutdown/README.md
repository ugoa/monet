# Graceful Shutdown

A graceful stop finishes the requests in flight, up to `shutdown_timeout`, then drops the rest.
Ctrl-C or SIGTERM starts one, and a second Ctrl-C stops at once. A handler can start one with the
`ShutdownHandle` state, which every worker has.

## Usage

```sh
cargo run -p graceful-shutdown
```

## Try it

```sh
curl 127.0.0.1:9527/slow    # then Ctrl-C the server within 5s: the request still gets its answer
curl 127.0.0.1:9527/quit    # a handler stops the server
```

## Your own trigger

`shutdown_signal` stops the server gracefully when a future of your own resolves, such as SIGHUP.
It replaces Ctrl-C and SIGTERM, so Ctrl-C then ends the process at once.

```rust
server.shutdown_signal(async || {
    monet::signal(libc::SIGHUP).await.expect("should listen for SIGHUP");
})
```
