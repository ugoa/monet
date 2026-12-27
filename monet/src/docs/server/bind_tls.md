Listens on a TCP address for HTTPS. It needs the `tls` feature.

Each connection starts with a TLS handshake, using the certificate and settings of a rustls
`ServerConfig`. The address resolves just like it does for [`bind`](Server::bind), so one server
can serve HTTPS on one port and plain HTTP on another:

```rust,no_run
# #[cfg(feature = "tls")] {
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
# }
```

The config comes from the [`rustls`](crate::rustls) crate that monet re-exports, which needs a
crypto provider. Turn on the `ring` or `aws_lc_rs` feature of `rustls` in the app, as the example
above does with `ring`.

The client and the server settle on the HTTP version during the handshake, from the protocols in
`config.alpn_protocols`. A client that offers HTTP/2, as every browser does, gets HTTP/2, and any
other client gets HTTP/1.1. If the list is empty, the server offers HTTP/2 and HTTP/1.1, in that
order. To serve HTTP/1.1 only, set it to `[b"http/1.1".to_vec()]`.

A handshake has to finish within the [`header_read_timeout`](Server::header_read_timeout). One
that fails or takes longer closes its connection, and the server logs it at the debug level, since
clients that reject a certificate cause this too.
