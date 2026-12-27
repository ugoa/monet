# Return a Response

The types a handler can return, and how each one sets the status, headers and body. They combine
in tuples: a status, then headers, then a body. A template rendered with `View::render` gets its
`Content-Type` from its name.

## Usage

```sh
cargo run -p return-response
```

## Try it

```sh
for path in str status status-and-body html page robots.txt json headers headers-and-body \
    status-headers-and-body redirect empty builder; do curl -i 127.0.0.1:9527/$path; echo; done
```
