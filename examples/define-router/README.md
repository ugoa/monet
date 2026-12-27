# Define a Router

A tour of routing: method routes, path parameters, catch-alls, `nest`, `merge`, and fallbacks at
three levels. A route's `.any(..)` covers the methods it lacks, a nested router's fallback covers
the paths under its prefix, and the router's fallback covers everything else.

## Usage

```sh
cargo run -p define-router
```

## Try it

```sh
curl 127.0.0.1:9527/item
curl -X PATCH 127.0.0.1:9527/item           # added by a second `.at("/item", ..)`
curl -X PUT 127.0.0.1:9527/item             # 405, from the route's `.any(..)`
curl -X DELETE 127.0.0.1:9527/anything      # `any` takes every method

# `QUERY` carries its query in the body, as JSON or as a form
curl -X QUERY 127.0.0.1:9527/search -H 'content-type: application/json' \
  --data '{"title": "monet", "year": 2026}'
curl -X QUERY 127.0.0.1:9527/search --data 'title=monet'      # curl sends a form by default
curl -X QUERY 127.0.0.1:9527/search -H 'content-type: text/plain' --data 'monet'   # 415

curl 127.0.0.1:9527/files/docs/2024/report.pdf
curl 127.0.0.1:9527/users/35/posts/7        # parameters in the prefix and in the route
curl -X POST 127.0.0.1:9527/users           # from a merged router

curl 127.0.0.1:9527/api/v2/proxy/users/7
curl 127.0.0.1:9527/api/v2/nope             # 404, from the nested router's fallback
curl 127.0.0.1:9527/nowhere                 # 404, from the router's fallback
```
