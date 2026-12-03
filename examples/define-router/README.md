# Define a Router

The ways to build a router: method routes, path parameters, catch-alls, `nest`, `merge`,
`serve_dir` and fallbacks.

## Usage

```sh
cargo run -p define-router
```

The server listens on `127.0.0.1:9527`.

## Try it

```sh
curl 127.0.0.1:9527/item
curl -X POST 127.0.0.1:9527/item
curl -X DELETE 127.0.0.1:9527/item
curl -X PATCH 127.0.0.1:9527/item     # added by a second `.at("/item", ..)`
curl -X PUT 127.0.0.1:9527/item       # 405, from the route's `.fallback(..)`
curl -X POST 127.0.0.1:9527/anything

curl 127.0.0.1:9527/public/hello
curl 127.0.0.1:9527/users/35/posts/7

curl 127.0.0.1:9527/users
curl -X POST 127.0.0.1:9527/users

curl 127.0.0.1:9527/files/docs/2024/report.pdf
curl 127.0.0.1:9527/api/v2/proxy/users/7/posts

curl 127.0.0.1:9527/nowhere           # 404, from the router's `.fallback(..)`
```
