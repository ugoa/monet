# Handle Errors

How monet rejects a request that it can't read, and how a handler reports its own failures.

The server logs every rejection under the `monet::rejection` target: a 4xx at TRACE, and a 5xx,
which means a bug in the app, at ERROR.

## Usage

```sh
cargo run -p handle-errors
```

The server listens on `127.0.0.1:9527`. The commands below use two shell variables:

```sh
J='content-type: application/json'
T='127.0.0.1:9527/transfer'
```

## Request errors

Each way of reading a request has its own error, and each error has its own status:

```sh
curl -i -H "$J" -d '{"name":"bob","age":30}' 127.0.0.1:9527/signup       # 200
curl -i -d '{"name":"bob","age":30}' 127.0.0.1:9527/signup               # 415: not JSON
curl -i -H "$J" -d '{"name":' 127.0.0.1:9527/signup                       # 400: broken JSON
curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/signup     # 422: wrong type
curl -i -d 'name=bob&age=old' 127.0.0.1:9527/signup-form                  # 422: wrong type
curl -i '127.0.0.1:9527/search?page=two'                                  # 400
curl -i 127.0.0.1:9527/users/abc                                          # 400
```

A body is read up to 2 MiB, unless `BodyLimit` sets another limit:

```sh
head -c 3000000 /dev/zero | curl -i --data-binary @- 127.0.0.1:9527/upload      # 413
head -c 3000000 /dev/zero | curl -i --data-binary @- 127.0.0.1:9527/big/upload  # 200
```

## The app's own errors

One handler uses `?` on monet's errors, the app's own error and a `StatusCode`:

```sh
curl -i 127.0.0.1:9527/balance/alice                                      # 200
curl -i 127.0.0.1:9527/balance/bob                                        # 402
curl -i 127.0.0.1:9527/balance/carol                                      # 404
```

The app's own error format, built from the status and the message of monet's error:

```sh
curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/api/signup # 422, as JSON
```

A handler matches only the errors that its way of reading the request can return:

```sh
curl -i -d '{"name":"bob","age":30}' 127.0.0.1:9527/strict-signup        # 415, its own text
```

## With thiserror

An app error type derived with thiserror. Each variant picks its status, and monet's errors convert
into it with `#[from]`:

```sh
curl -i -H "$J" -d '{"from":"alice","to":"bob","amount":10}' $T          # 200
curl -i -H "$J" -d '{"from":"alice","to":"zed","amount":10}' $T          # 404: no such account
curl -i -H "$J" -d '{"from":"bob","to":"alice","amount":10}' $T          # 409: not enough money
curl -i -H "$J" -d '{"from":"vault","to":"alice","amount":10}' $T        # 500: the cause is logged
curl -i -H "$J" -d '{"from":"alice"}' $T                                  # 422: from monet
```

## With anyhow

An app error built on anyhow, so that `?` works on any error. monet's errors keep their own 4xx,
even behind `.context(..)`. Any other error isn't the client's fault: the client gets a bare 500,
and the log gets the whole chain of causes.

```sh
curl -i 127.0.0.1:9527/reports/2024                                       # 200
curl -i 127.0.0.1:9527/reports/2025                                       # 500: corrupt data
curl -i 127.0.0.1:9527/reports/1999                                       # 404
curl -i 127.0.0.1:9527/reports/last-year                                  # 400: from monet
```

## Bugs

Bugs in the app are 500s, and are logged at ERROR:

```sh
curl -i 127.0.0.1:9527/route-bug  # the route has no path parameters
curl -i 127.0.0.1:9527/panic      # the handler panics; the connection stays open
```
