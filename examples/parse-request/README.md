# Parse a Request

All the ways to read a request: path parameters, the query, headers, a form, a multipart form
(field by field, or into one struct), JSON, the raw body, and a value that a middleware adds with
`insert_ext`. Bodies are read up to 2 MiB, unless `BodyLimit` sets a different limit.

## Usage

```sh
cargo run -p parse-request
```

## Try it

```sh
curl 127.0.0.1:9527/path/42/alice
curl '127.0.0.1:9527/query?page=2&per_page=10'
curl -H 'user-agent: demo' 127.0.0.1:9527/headers
curl -d 'name=alice&email=a@b.c' 127.0.0.1:9527/form
curl -F title=holiday -F photo=@Cargo.toml 127.0.0.1:9527/upload
curl -F title=holiday -F cover=@Cargo.toml -F photos=@README.md 127.0.0.1:9527/album
curl -H 'content-type: application/json' -d '{"email":"a@b.c","password":"x"}' 127.0.0.1:9527/json
curl -d 'raw bytes' 127.0.0.1:9527/bytes
curl -H 'user: alice' 127.0.0.1:9527/me
curl 127.0.0.1:9527/me                     # 401, from the middleware
```
