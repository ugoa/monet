# HTTP/2

Many requests at once on one connection. The same app listens twice: with TLS, where browsers use
HTTP/2, and without, where they use HTTP/1.1.

## Usage

```sh
cargo run -p http2
# or on compio
cargo run -p http2 --features compio
```

The server listens on `127.0.0.1:9443` for HTTPS and on `127.0.0.1:9527` for plain HTTP.

## Try it in a browser

The page sends 24 requests at once, and the server takes 200 ms for each. Open both addresses:

| Address | Version | Connections | Time |
| --- | --- | --- | --- |
| https://localhost:9443 | HTTP/2 | 1 | about 200 ms |
| http://localhost:9527 | HTTP/1.1 | 6 | about 800 ms |

An HTTP/1.1 connection carries one request at a time, and browsers open at most 6 connections to a
server, so the requests run in 4 rounds of 6. An HTTP/2 connection carries them all side by side.

The browser warns about the certificate, because the example signs its own. Continue anyway, or see
the `https-tls` example for a certificate that the browser trusts.

## Try it with curl

`-Z` sends the requests in parallel, and `-k` accepts the certificate. The first column counts the
requests on each connection:

```sh
# HTTP/2, which curl offers during the TLS handshake: 24 requests on 1 connection
curl -skZ 'https://localhost:9443/slow/[1-24]' | sort | uniq -c

# HTTP/1.1 on 6 connections, as a browser does: 4 requests on each
curl -skZ --http1.1 --parallel-max 6 'https://localhost:9443/slow/[1-24]' | sort | uniq -c

# HTTP/2 without TLS (h2c): 24 requests on 1 connection
curl -sZ --http2-prior-knowledge 'http://localhost:9527/slow/[1-24]' | sort | uniq -c

# HTTP/1.1, since curl doesn't know that the server speaks HTTP/2
curl http://localhost:9527/slow/1
```

Without TLS, a client gets HTTP/2 only if it starts with it, as gRPC clients and some proxies do. The
server doesn't switch from HTTP/1.1 to HTTP/2 with an `Upgrade` header, which is what `curl --http2`
asks for.

## Limit the requests of a connection

A connection may have 200 requests in flight, and the client holds back the rest.
`Server::http2_max_concurrent_streams` changes the limit. With `.http2_max_concurrent_streams(6)`, the
page takes about 800 ms over HTTP/2 too, still on 1 connection.
