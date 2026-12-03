# TLS

HTTPS with HTTP/2, next to plain HTTP.

## Usage

```sh
cargo run -p tls
# or on compio
cargo run -p tls --features compio
```

The server serves HTTPS on `127.0.0.1:9443` and plain HTTP on `127.0.0.1:9527`.

## Try it

```sh
curl -k https://127.0.0.1:9443             # HTTP/2.0, since curl offers it during the handshake
curl -k --http1.1 https://127.0.0.1:9443   # HTTP/1.1
curl http://127.0.0.1:9527                 # HTTP/1.1, without TLS
```

`-k` tells curl to accept the self-signed certificate that the example makes for `localhost` when
it is given none. A browser warns about that certificate in the same way.

## A real certificate

To serve a real certificate, such as one from Let's Encrypt, pass its files:

```sh
TLS_CERT=fullchain.pem TLS_KEY=privkey.pem cargo run -p tls
```
