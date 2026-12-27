# CORS

Cross-origin requests with `Cors`, where a page on one origin calls an API on another.

## Usage

```sh
cargo run -p cors
# or on compio
cargo run -p cors --features compio-rt
```

Then open http://localhost:9527 in a browser. The server listens on `127.0.0.1:9527`.

## Try it in a browser

The page calls the API at http://127.0.0.1:9527. The host is different, so the browser treats it
as another origin and applies CORS, even though both are this same server. Each button shows one
case:

- **Read the note** is a simple `GET`. The browser sends it at once, with an `Origin` header, and
  lets the page read the answer because the API allows that origin. The page can read the `ETag`
  because the API exposes it.
- **Save the note** is a `PUT` with JSON and an `Authorization` header, so the browser first sends
  a preflight `OPTIONS` request, which `Cors` answers. Only then does it send the `PUT`.
- **Send a header that isn't allowed** adds `X-Debug`. The preflight's answer doesn't list it, so
  the browser never sends the request, and the page only sees a network error.

The terminal logs each request, so the preflight `OPTIONS` requests can be seen as they arrive.

Open the page at http://127.0.0.1:9527 instead, and the API is on the page's own origin: the
browser sends no preflights, and the buttons work without any CORS headers. Change the origin in
`allow_origins` in `main`, and every call from the page fails.

## Try it with curl

Nothing enforces CORS in a terminal, so curl shows every answer:

```sh
# A preflight from the allowed origin: 204, with the allowed methods and headers
curl -i -X OPTIONS 127.0.0.1:9527/api/note -H 'Origin: http://localhost:9527' \
    -H 'Access-Control-Request-Method: PUT' \
    -H 'Access-Control-Request-Headers: content-type, authorization'

# The same preflight from another origin: 403
curl -i -X OPTIONS 127.0.0.1:9527/api/note -H 'Origin: http://evil.example' \
    -H 'Access-Control-Request-Method: PUT'

# A request without `Origin` gets no CORS headers, but curl shows the answer anyway
curl -i 127.0.0.1:9527/api/note
```
