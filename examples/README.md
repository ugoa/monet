# Examples

Each example is a workspace member. Run one with `cargo run -p <name>`, then try the commands
below in another terminal. Every example listens on `0.0.0.0:9527`.

## custom-shutdown-signal

The server chooses its own stop triggers with `shutdown_signal`: SIGTERM, SIGHUP, or an uptime
limit of 10 minutes. Each one stops the server gracefully. monet then leaves SIGINT alone, so
Ctrl-C still ends the process at once.

```sh
curl 0.0.0.0:9527/slow &    # a 5s request, then within 5s:
kill -HUP <pid>             # the request still gets its answer, then the server stops
```

Uses tokio's signals, so it needs the default `tokio-rt` runtime.

## define-handler

```sh
curl 0.0.0.0:9527/
curl 0.0.0.0:9527/fn
curl 0.0.0.0:9527/fn-with-state
curl 0.0.0.0:9527/fn-with-states
curl 0.0.0.0:9527/closure
curl 0.0.0.0:9527/closure-with-state
curl 0.0.0.0:9527/custom
```

## define-middleware

```sh
curl -i 0.0.0.0:9527/order            # stdout: GET /order, outer >, inner >, handler, inner <, outer <
curl -i 0.0.0.0:9527/order/skipped    # stdout: GET /order/skipped, handler

curl 0.0.0.0:9527/private             # 401
curl -H 'token: secret' 0.0.0.0:9527/private
curl -H 'token: secret' 0.0.0.0:9527/private/stats

curl -i 0.0.0.0:9527/panic            # 500, and the worker keeps serving
```

## define-router

```sh
curl 0.0.0.0:9527/item
curl -X POST 0.0.0.0:9527/item
curl -X DELETE 0.0.0.0:9527/item
curl -X PATCH 0.0.0.0:9527/item       # added by a second `.at("/item", ..)`
curl -X PUT 0.0.0.0:9527/item         # 405, from the route's `.fallback(..)`
curl -X POST 0.0.0.0:9527/anything

curl 0.0.0.0:9527/public/hello
curl 0.0.0.0:9527/users/35/posts/7

curl 0.0.0.0:9527/users
curl -X POST 0.0.0.0:9527/users

curl 0.0.0.0:9527/files/docs/2024/report.pdf
curl 0.0.0.0:9527/api/v2/proxy/users/7/posts

curl 0.0.0.0:9527/assets/hello.html

curl 0.0.0.0:9527/nowhere             # 404, from the router's `.fallback(..)`
```

## graceful-shutdown

Press Ctrl-C once to stop the server gracefully, and a second time to stop it now. The server
also stops when a handler asks it to, and by itself after 10 minutes.

```sh
curl 0.0.0.0:9527/slow         # press Ctrl-C within 5s: the request still gets its answer
curl 0.0.0.0:9527/log/hello    # buffered, and written out once the server has stopped
curl 0.0.0.0:9527/quit         # a handler stops the server
```

A graceful stop waits up to 10s for requests to finish, then drops what is left.

## manage-state

```sh
curl 0.0.0.0:9527/
curl 0.0.0.0:9527/visits                 # the visits of all workers

curl -X PUT -d 'blue' 0.0.0.0:9527/kv/color
curl 0.0.0.0:9527/kv/color
curl 0.0.0.0:9527/kv/size             # 404

curl 0.0.0.0:9527/auth/login
curl 0.0.0.0:9527/auth/stats
curl 0.0.0.0:9527/metrics

curl 0.0.0.0:9527/stats
```

## parse-request

```sh
curl 0.0.0.0:9527/path/42/alice
curl '0.0.0.0:9527/query?page=2&per_page=10'
curl '0.0.0.0:9527/query?page=two'                      # 400
curl '0.0.0.0:9527/raw-query?a=1&b'
curl -H 'user-agent: demo' 0.0.0.0:9527/headers
curl -d 'name=alice&email=a@b.c' 0.0.0.0:9527/form
curl -H 'content-type: application/json' -d '{"email":"a@b.c","password":"x"}' 0.0.0.0:9527/json
curl -d 'raw bytes' 0.0.0.0:9527/bytes

curl -H 'user: alice' 0.0.0.0:9527/me
curl 0.0.0.0:9527/me                                    # 401
```

## return-response

```sh
curl -i 0.0.0.0:9527/str
curl -i 0.0.0.0:9527/string
curl -i 0.0.0.0:9527/status
curl -i 0.0.0.0:9527/status-and-body
curl -i 0.0.0.0:9527/html
curl -i 0.0.0.0:9527/json
curl -i 0.0.0.0:9527/form
curl -i 0.0.0.0:9527/bytes
curl -i 0.0.0.0:9527/headers
curl -i 0.0.0.0:9527/empty
curl -i 0.0.0.0:9527/result/7
curl -i 0.0.0.0:9527/result/0
curl -i 0.0.0.0:9527/builder
```

## spawn-job

`monet::block_on` migrates the db before the server starts. Once every worker has started, four
`on_ready` jobs announce the version, warm up, send a heartbeat every 5s until the server stops,
and report how long startup took. See stdout.

Each curl opens a connection, and connections go to the workers in turn. A job spawned by a
handler runs on that worker, so check it over the same connection:

```sh
curl 0.0.0.0:9527/status
curl 0.0.0.0:9527/fire                                    # stdout after 1s: plain job done
curl 0.0.0.0:9527/refresh 0.0.0.0:9527/status             # cache warmed: false, 1 queued, 0 done
curl --rate 1/s 0.0.0.0:9527/refresh 0.0.0.0:9527/status  # cache warmed: true, 1 queued, 1 done
```

An `on_ready` job takes one of three forms. Each one runs on the thread that calls `run`,
once every worker has started, so it needn't be `Send`:

- A plain future: pass what calling the function returns, as in `.on_ready(announce(version))`.
- An async function without arguments: pass the function itself, as in `.on_ready(warm_up)`.
- An async function that takes the server's handle: pass the function itself, as in
  `.on_ready(heartbeat)`. A graceful stop waits for it.

A closure may also borrow from `main`, as the one that reports how long startup took does. It
needn't be `'static`, because `run` returns only once every job is done.
