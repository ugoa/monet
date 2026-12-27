# WebSocket

`req.into_websocket()` checks the handshake, and the `on_upgrade` callback then talks to the
client. The callback runs on the worker that took the request, and can borrow its state.

- `/echo` sends each message back, and pings the client every 10 seconds.
- `/chat` is a room whose guests can be on different workers. The room is a broadcast channel that
  every worker shares, so it's `Send` and `Sync`. Each worker builds its own name, so that one
  doesn't need to be. When the server stops, every socket closes with code 1001.

## Usage

```sh
cargo run -p websocket
```

## Try it

With a client such as `websocat`:

```sh
websocat ws://localhost:9527/echo
websocat ws://localhost:9527/chat     # in two terminals: each guest lands on another worker
curl -i 127.0.0.1:9527/echo           # 400: not a WebSocket handshake
```
