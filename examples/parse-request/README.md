# Parse a Request

The ways to read a request: path parameters, queries, headers, cookies, forms, uploads, JSON, the
raw body, and a value that a middleware adds.

## Usage

```sh
cargo run -p parse-request
```

The server listens on `127.0.0.1:9527`.

## Try it

```sh
curl 127.0.0.1:9527/path/42/alice
curl '127.0.0.1:9527/query?page=2&per_page=10'
curl '127.0.0.1:9527/raw-query?a=1&b'
curl -H 'user-agent: demo' 127.0.0.1:9527/headers
curl -b 'theme=dark; lang=en' 127.0.0.1:9527/cookies
curl -d 'name=alice&email=a@b.c' 127.0.0.1:9527/form
curl -F title=holiday -F photo=@Cargo.toml 127.0.0.1:9527/upload
curl -i -d 'title=holiday' 127.0.0.1:9527/upload         # 415: not a multipart form
curl -F title=holiday -F cover=@Cargo.toml -F photos=@README.md -F photos=@Cargo.toml \
    127.0.0.1:9527/album
curl -i -F title=holiday 127.0.0.1:9527/album           # 422: missing field `cover`
curl -H 'content-type: application/json' -d '{"email":"a@b.c","password":"x"}' 127.0.0.1:9527/json
curl -d 'raw bytes' 127.0.0.1:9527/bytes

curl -H 'user: alice' 127.0.0.1:9527/me
curl 127.0.0.1:9527/me                                  # 401
```
