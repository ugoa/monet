# Define a Middleware

The ways to define a middleware, the order in which middleware runs, and the routes that each one
wraps. `RateLimit` is a middleware as another crate would provide it: it lists the states that it
needs in `required_state`, so a server without one of them doesn't start.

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

# A middleware from another crate, with states of its own: 3 requests a minute, then 429
for i in 1 2 3 4; do curl -s -o /dev/null -w '%{http_code}\n' 127.0.0.1:9527/limited; done

curl -i 127.0.0.1:9527/panic          # 500, and the worker keeps serving
```
