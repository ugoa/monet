# WebSocket Upgrade

A handler checks the WebSocket handshake with `req.into_websocket()`, and its callback talks to the
client once the connection is upgraded. The callback runs on the worker that served the request,
so it can borrow the worker's states, which needn't be `Send`.

## Usage

```sh
cargo run -p websocket-upgrade
# or on compio
cargo run -p websocket-upgrade --features compio
```

The server listens on `127.0.0.1:9527`.

## Try it

Any WebSocket client can talk to the server, such as `websocat`:

```sh
websocat ws://localhost:9527/echo    # echoes each message
websocat ws://localhost:9527/clock   # the time every second, until the server stops
curl -i 127.0.0.1:9527/echo          # 400: not a WebSocket handshake
```

The server logs each socket's life at INFO: when it opens, each message, and how it closes. The
thread ID in each line shows which worker serves the socket.

## Stopping

An open socket keeps a graceful stop waiting until the shutdown timeout, 5 seconds here. The clock
closes itself as soon as the server starts to stop, while the echo socket doesn't, so it is dropped
when the timeout passes.

The echo socket also pings the client every 10 seconds, and ends if the client stops answering.
