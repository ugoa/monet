# HTTPS and HTTP/2

One app on two ports, both serving HTTP/2 and HTTP/1.1:

| Port | Listener | Who gets HTTP/2 |
| --- | --- | --- |
| 9443 | `bind_tls` | clients that offer it in the TLS handshake, as browsers do |
| 9527 | `bind` | clients that start with it (h2c), such as gRPC clients or a proxy in front |

The certificate is self-signed, unless `TLS_CERT` and `TLS_KEY` name PEM files.

## Usage

```sh
cargo run -p https-http2
TLS_CERT=fullchain.pem TLS_KEY=privkey.pem cargo run -p https-http2
```

## Try it

Open https://localhost:9443 and http://localhost:9527. The page sends 24 requests of 200 ms each:
HTTP/2 runs them side by side on one connection in about 200 ms, while HTTP/1.1 needs 6
connections and about 800 ms.

```sh
curl -skZ 'https://localhost:9443/slow/[1-24]' | sort | uniq -c                 # 24 on 1 connection
curl -skZ --http1.1 'https://localhost:9443/slow/[1-24]' | sort | uniq -c       # HTTP/1.1
curl -sZ --http2-prior-knowledge 'http://localhost:9527/slow/[1-24]' | sort | uniq -c   # h2c
```

For a certificate that browsers trust locally, make one with [mkcert](https://github.com/FiloSottile/mkcert):
`mkcert -install && mkcert -cert-file cert.pem -key-file key.pem localhost 127.0.0.1`.
