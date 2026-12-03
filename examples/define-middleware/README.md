# Define a Middleware

The ways to define a middleware, the order in which middleware runs, and the routes that each one
wraps.

## Usage

```sh
cargo run -p define-middleware
```

The server listens on `127.0.0.1:9527`.

## Try it

```sh
curl -i 127.0.0.1:9527/order          # stdout: GET /order, outer >, inner >, handler, inner <, outer <
curl -i 127.0.0.1:9527/order/skipped  # stdout: GET /order/skipped, handler

curl 127.0.0.1:9527/private           # 401
curl -H 'token: secret' 127.0.0.1:9527/private
curl -H 'token: secret' 127.0.0.1:9527/private/stats

curl -i 127.0.0.1:9527/panic          # 500, and the worker keeps serving
```
