# Define a Handler

A handler can be defined in a few ways:

- an async function, with or without states,
- a closure, with or without states,
- a type that implements `Handler` by hand.

## Usage

```sh
cargo run -p define-handler
```

The server listens on `127.0.0.1:9527`.

## Try it

```sh
curl 127.0.0.1:9527/
curl 127.0.0.1:9527/fn
curl 127.0.0.1:9527/fn-with-state
curl 127.0.0.1:9527/fn-with-states
curl 127.0.0.1:9527/closure
curl 127.0.0.1:9527/closure-with-state
curl 127.0.0.1:9527/custom
```
