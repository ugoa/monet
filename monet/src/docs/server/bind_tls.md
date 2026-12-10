Listens on a TCP address for HTTPS. It needs the `tls` feature.

Each connection starts with a TLS handshake, using the certificate and the settings of `config`.
The address resolves as it does for [`bind`](Self::bind), and each call adds another listener, so
one server can serve HTTPS on one port and plain HTTP on another:

```rust,no_run
use std::sync::Arc;

use monet::{
    Router, Server,
    rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

let certs = CertificateDer::pem_file_iter("cert.pem")
    .and_then(|certs| certs.collect())
    .expect("the certificate file is readable");
let key = PrivateKeyDer::from_pem_file("key.pem").expect("the key file is readable");
let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
    .with_safe_default_protocol_versions()
    .expect("ring supports the default TLS versions")
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .expect("the key matches the certificate");

Server::new(Router::new)
    .bind_tls("0.0.0.0:443", config)
    .bind("0.0.0.0:80")
    .run();
```

`config` comes from the [`rustls`] crate that monet re-exports, which needs a crypto provider.
Enable the `ring` or `aws_lc_rs` feature of `rustls` in your app, as the example above does with
`ring`.

# HTTP versions

The client and the server agree on the HTTP version during the handshake, from the protocols in
`config.alpn_protocols`. A client that offers HTTP/2, as every browser does, gets HTTP/2, and any
other client gets HTTP/1.1. When the list is empty, the server offers HTTP/2 and HTTP/1.1, in that
order. Set it to `[b"http/1.1".to_vec()]` to serve HTTP/1.1 only.

# Handshakes

A handshake must finish within the [`header_read_timeout`](Self::header_read_timeout). One that
fails or takes longer closes its connection, and the server logs it at the debug level, because
clients that reject a certificate cause it too.

# Panics

If `addr` can't be resolved.
