# HTTP/2, with and without TLS

Many requests at once on one connection. The same app listens twice, and both ports serve HTTP/2 and
HTTP/1.1:

| Port | TLS | Who gets HTTP/2 |
| --- | --- | --- |
| 9443, from `bind_tls` | yes | Clients that offer it during the TLS handshake, as browsers do |
| 9527, from `bind` | no | Clients that start with it, as gRPC clients and some proxies do |

## Usage

```sh
cargo run -p http2-tls
# or on compio
cargo run -p http2-tls --features compio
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
```

## HTTP/2 without TLS

This is also called h2c. It's for clients that you control, such as your other services, or a proxy
that handles TLS in front of the app:

```text
browser ── HTTP/2 with TLS ──> proxy ── HTTP/2 without TLS ──> app
```

Nothing is encrypted, so use it only on a network that you trust. An app that needs only this has no
certificate: turn on monet's `http2` feature instead of `tls`, and call only `bind`.

There is no handshake to agree on a version, so the client must know that the server speaks HTTP/2:

```sh
# HTTP/2 from the first byte: 24 requests on 1 connection
curl -sZ --http2-prior-knowledge 'http://localhost:9527/slow/[1-24]' | sort | uniq -c

# HTTP/1.1, since curl doesn't know that the server speaks HTTP/2
curl http://localhost:9527/slow/1

# HTTP/1.1 too: this asks to switch with an `Upgrade` header, which monet ignores
curl --http2 http://localhost:9527/slow/1
```

## Limit the requests of a connection

A connection may have 200 requests in flight, and the client holds back the rest.
`Server::http2_max_concurrent_streams` changes the limit. With `.http2_max_concurrent_streams(6)`, the
page takes about 800 ms over HTTP/2 too, still on 1 connection.
