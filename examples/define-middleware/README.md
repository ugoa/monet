# Define a Middleware

A middleware is an async function that gets the request and `next`, or a type that implements
`Middleware`. `Router::wrap` applies it to the routes added before it, and the last `wrap` runs
first. `Route::wrap` does the same for the methods of one route, so on `/posts` only `POST` needs a
token.

A middleware can take states like a handler. `RateLimit` is one as another crate would ship it: it
lists its states in `required_state`, so a server that lacks one doesn't start.

## Usage

```sh
cargo run -p define-middleware
```

## Try it

```sh
curl -i 127.0.0.1:9527/order          # stdout: outer >, inner >, handler, inner <, outer <
curl 127.0.0.1:9527/order/skipped     # stdout: handler

curl 127.0.0.1:9527/posts             # open to everyone
curl -i -X POST 127.0.0.1:9527/posts  # 401
curl -X POST -H 'token: secret' 127.0.0.1:9527/posts

for i in 1 2 3 4; do curl -s -o /dev/null -w '%{http_code}\n' 127.0.0.1:9527/limited; done   # 429 at the 4th

curl -i 127.0.0.1:9527/nowhere        # 404: a group's middleware guards only its own routes
```
