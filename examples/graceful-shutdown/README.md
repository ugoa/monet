# Graceful Shutdown

Press Ctrl-C once to stop the server gracefully, and a second time to stop it now. The server also
stops when a handler asks it to, and by itself after 10 minutes.

A graceful stop waits up to 10 seconds for requests to finish, then drops what is left.

## Usage

```sh
cargo run -p graceful-shutdown
```

The server listens on `127.0.0.1:9527`.

## Try it

```sh
curl 127.0.0.1:9527/slow       # press Ctrl-C within 5s: the request still gets its answer
curl 127.0.0.1:9527/log/hello  # buffered, and written out once the server has stopped
curl 127.0.0.1:9527/quit       # a handler stops the server
```
