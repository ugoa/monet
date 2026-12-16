# Server-Sent Events

Responses that stream: server-sent events with `Sse`, and a plain body with `Body::from_stream`.

## Usage

```sh
cargo run -p server-sent-events
# or on compio
cargo run -p server-sent-events --features compio-rt
```

Then open http://localhost:9527 in a browser. The server listens on `127.0.0.1:9527`.

## Try it

From a terminal:

```sh
curl -N 127.0.0.1:9527/clock # an event every second, and a comment after 5s of silence
curl -N 127.0.0.1:9527/lines # five lines, one every half second
```

The clock never ends on its own, but it gets `control.shutdown_triggered()`, so it ends when the
server starts a graceful stop, and Ctrl-C doesn't wait for open pages. The browser then reconnects,
and once the server is back, it continues from the last event ID that it saw.
