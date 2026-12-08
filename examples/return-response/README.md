# Return a Response

The types a handler can return, and how each one sets the status, the headers and the body.

## Usage

```sh
cargo run -p return-response
```

The server listens on `127.0.0.1:9527`.

## Try it

```sh
curl -i 127.0.0.1:9527/str
curl -i 127.0.0.1:9527/string
curl -i 127.0.0.1:9527/status
curl -i 127.0.0.1:9527/status-and-body
curl -i 127.0.0.1:9527/html
curl -i 127.0.0.1:9527/page          # a template, as text/html
curl -i 127.0.0.1:9527/robots.txt    # a template, as text/plain
curl -i 127.0.0.1:9527/sitemap.xml   # a template, as text/xml
curl -i 127.0.0.1:9527/json
curl -i 127.0.0.1:9527/form
curl -i 127.0.0.1:9527/bytes
curl -i 127.0.0.1:9527/headers
curl -i 127.0.0.1:9527/header-array
curl -i 127.0.0.1:9527/headers-and-body
curl -i 127.0.0.1:9527/repeated-headers
curl -i 127.0.0.1:9527/dynamic-header/notes
curl -i 127.0.0.1:9527/dynamic-header/a%0Ab   # 500, since the name has a line break
curl -i 127.0.0.1:9527/created
curl -i 127.0.0.1:9527/accepted
curl -i 127.0.0.1:9527/cookies/set
curl -i 127.0.0.1:9527/cookies/clear
curl -i 127.0.0.1:9527/redirect
curl -i 127.0.0.1:9527/empty
curl -i 127.0.0.1:9527/builder
```
