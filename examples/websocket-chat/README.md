# WebSocket Chat

A chat room whose guests are served by different workers.

Each worker serves its own sockets, so the room itself must be shared: it's a broadcast channel
that every socket subscribes to, and every worker holds a clone of. A state that all workers share
has to be `Send` and `Sync`; a state that each worker builds for itself, like the worker's name
here, needn't be.

## Usage

```sh
cargo run -p websocket-chat
# or on compio
cargo run -p websocket-chat --features compio
```

The server listens on `127.0.0.1:9527`.

## Try it

Open two or more clients, such as `websocat`, in different terminals:

```sh
websocat ws://localhost:9527/chat
```

Connections go to the two workers in turn, so the first two guests are served by different
workers, and each line that they type reaches both.

## Stopping

When the server stops, each socket closes itself with code 1001. A browser answers that close at
once, but `websocat` answers it only once its input ends, so press Ctrl-D in its terminal. Until
then, the stop waits for it, up to the 5-second shutdown timeout.
