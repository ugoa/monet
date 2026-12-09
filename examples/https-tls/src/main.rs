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
/// or else from the ones that mkcert made in `certs/`.
fn certificate() -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    let file = |var: &str, default: &str| {
        env::var(var).unwrap_or_else(|_| format!("{}/certs/{default}", env!("CARGO_MANIFEST_DIR")))
    };
    let (cert, key) = (file("TLS_CERT", "cert.pem"), file("TLS_KEY", "key.pem"));
    let hint = "make them with mkcert, as the README shows";
    let chain = CertificateDer::pem_file_iter(&cert)
        .and_then(|certs| certs.collect())
        .unwrap_or_else(|e| panic!("cannot read the certificates in {cert}: {e}; {hint}"));
    let key = PrivateKeyDer::from_pem_file(&key)
        .unwrap_or_else(|e| panic!("cannot read the private key in {key}: {e}; {hint}"));
    (chain, key)
}

fn main() {
    tracing_subscriber::fmt().init();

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
