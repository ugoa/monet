# HTTPS with TLS

HTTPS with HTTP/2, next to plain HTTP.

## Make a certificate

The example reads its certificate from `certs/`. Make one with [mkcert](https://github.com/FiloSottile/mkcert),
which creates a local certificate authority and certificates that it signs:

```sh
brew install mkcert   # or see mkcert's README for other systems
mkcert -install       # once: trust mkcert's authority on this machine

cd examples/https-tls
mkdir -p certs
mkcert -cert-file certs/cert.pem -key-file certs/key.pem localhost 127.0.0.1 ::1
```

The certificate is valid for `localhost`, `127.0.0.1` and `::1`.

## Usage

```sh
cargo run -p https-tls
# or on compio
cargo run -p https-tls --features compio
```

The server serves HTTPS on `127.0.0.1:9443` and plain HTTP on `127.0.0.1:9527`.

## Try it

Open `https://localhost:9443` in a browser: it trusts the certificate, because `mkcert -install` added
mkcert's authority to the system. From a terminal, point curl at that authority.

```sh
CA="$(mkcert -CAROOT)/rootCA.pem"
curl --cacert "$CA" https://localhost:9443             # HTTP/2.0, since curl offers it during the handshake
curl --cacert "$CA" --http1.1 https://localhost:9443   # HTTP/1.1
curl http://127.0.0.1:9527                             # HTTP/1.1, without TLS
```

## A real certificate

To serve a real certificate, such as one from Let's Encrypt, pass its files:

```sh
TLS_CERT=fullchain.pem TLS_KEY=privkey.pem cargo run -p https-tls
```
