//! HTTPS with HTTP/2, next to plain HTTP.
//!
//! Run it with `cargo run -p tls`, or on compio with `cargo run -p tls --features compio`. It
//! serves HTTPS on `127.0.0.1:9443` and plain HTTP on `127.0.0.1:9527`. In another terminal:
//!
//! ```sh
//! curl -k https://127.0.0.1:9443             # HTTP/2.0, since curl offers it during the handshake
//! curl -k --http1.1 https://127.0.0.1:9443   # HTTP/1.1
//! curl http://127.0.0.1:9527                 # HTTP/1.1, without TLS
//! ```
//!
//! `-k` tells curl to accept the self-signed certificate that the example makes for `localhost`
//! when it is given none. A browser warns about that certificate in the same way. To serve a real
//! one, such as a Let's Encrypt certificate, pass its files:
//!
//! ```sh
//! TLS_CERT=fullchain.pem TLS_KEY=privkey.pem cargo run -p tls
//! ```

use std::{env, sync::Arc};

use monet::{
    Request, Router, Server, get,
    rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

async fn hello(req: Request) -> String {
    format!("hello over {:?}\n", req.version())
}

/// The certificate chain and private key from the PEM files that `TLS_CERT` and `TLS_KEY` name,
/// or a self-signed certificate for `localhost`.
fn certificate() -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    if let (Ok(cert), Ok(key)) = (env::var("TLS_CERT"), env::var("TLS_KEY")) {
        let chain = CertificateDer::pem_file_iter(&cert)
            .and_then(|certs| certs.collect())
            .unwrap_or_else(|e| panic!("cannot read the certificates in {cert}: {e}"));
        let key = PrivateKeyDer::from_pem_file(&key)
            .unwrap_or_else(|e| panic!("cannot read the private key in {key}: {e}"));
        return (chain, key);
    }
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
        .expect("should make a self-signed certificate");
    let key = PrivateKeyDer::try_from(certified.key_pair.serialize_der())
        .expect("should encode the key of the self-signed certificate");
    (vec![certified.cert.der().clone()], key)
}

fn main() {
    let (chain, key) = certificate();
    // With no `alpn_protocols` set, monet offers HTTP/2 and HTTP/1.1.
    let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring should support the default TLS versions")
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .expect("the private key should match the certificate");

    Server::new(|| Router::new().at("/", get(hello)))
        .bind_tls("127.0.0.1:9443", config)
        .bind("127.0.0.1:9527")
        .run();
}
