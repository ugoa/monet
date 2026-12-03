# Custom Fallback

Fallbacks at three levels:

- A route's fallback handles the methods that the route has no handler for.
- A nested router's fallback handles the paths under its prefix.
- The router's fallback handles everything else.

Each one answers 200 here, to show that a fallback can return any response.

## Usage

```sh
cargo run -p custom-fallback
```

The server listens on `127.0.0.1:9527`.

## Try it

```sh
curl 127.0.0.1:9527/item                       # read
curl -X POST 127.0.0.1:9527/item               # the route's fallback
curl -X DELETE 127.0.0.1:9527/anything         # a route that is only a fallback

curl 127.0.0.1:9527/api/v1/proxy/users/7       # version: v1, Rest: users/7
curl 127.0.0.1:9527/api/v1/nope                # the nested router's fallback
curl 127.0.0.1:9527/api/v1                     # the nested fallback also covers the prefix
curl 127.0.0.1:9527/api/v1/                    # in both forms

curl 127.0.0.1:9527/nowhere                    # the router's fallback
```
