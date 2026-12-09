# Handle Errors

monet's errors carry their own status, and `?` returns them as they are. An app's own error picks
its response with `IntoResponse`, alone or with thiserror or anyhow. `Rejection` covers every monet
error, for an app that wants its own format, and `find_rejection` finds one behind anyhow's
context. monet logs each rejection under `monet::rejection`: a 4xx at TRACE, a 5xx at ERROR.

## Usage

```sh
cargo run -p handle-errors
J='content-type: application/json'
```

## Try it

```sh
curl -i -H "$J" -d '{"name":"bob","age":30}' 127.0.0.1:9527/signup      # 200
curl -i -d '{"name":"bob","age":30}' 127.0.0.1:9527/signup              # 415: not JSON
curl -i -H "$J" -d '{"name":' 127.0.0.1:9527/signup                      # 400: broken JSON
curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/signup    # 422: wrong type
head -c 3000000 /dev/zero | curl -i --data-binary @- 127.0.0.1:9527/upload       # 413: over 2 MiB
head -c 3000000 /dev/zero | curl -i --data-binary @- 127.0.0.1:9527/big/upload   # 200: BodyLimit

curl -i 127.0.0.1:9527/balance/bob                                       # 402: a StatusCode
curl -i 127.0.0.1:9527/balance/carol                                     # 404: the app's error
curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/api/signup   # 422, as JSON

T=127.0.0.1:9527/transfer                                                # with thiserror
curl -i -H "$J" -d '{"from":"alice","to":"zed","amount":10}' $T          # 404
curl -i -H "$J" -d '{"from":"bob","to":"alice","amount":10}' $T          # 409
curl -i -H "$J" -d '{"from":"vault","to":"alice","amount":10}' $T        # 500, the cause logged

curl -i 127.0.0.1:9527/reports/2025                                      # 500 with anyhow, logged
curl -i 127.0.0.1:9527/reports/last-year                                 # 400: monet's, kept
curl -i 127.0.0.1:9527/panic                                             # 500, logged
```
