# Graceful Shutdown

A graceful stop lets the requests in flight finish, up to `shutdown_timeout`, then drops whatever
is left. Ctrl-C or SIGTERM starts one, and a second Ctrl-C stops right away. A handler can start
one too, with the `Control` state that every worker has.

## Usage

```sh
cargo run -p graceful-shutdown
```

## Try it

```sh
curl 127.0.0.1:9527/slow    # then Ctrl-C the server within 5s: the request still gets its answer
curl 127.0.0.1:9527/quit    # a handler stops the server
```

## A custom trigger

`shutdown_signal` stops the server gracefully when some other future resolves, such as one for
SIGHUP. It takes the place of Ctrl-C and SIGTERM, so Ctrl-C then ends the process at once.

```rust
server.shutdown_signal(async || {
    monet::signal(libc::SIGHUP).await.expect("should listen for SIGHUP");
})
```
