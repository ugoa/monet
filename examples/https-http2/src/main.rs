use std::{env, sync::Arc, time::Duration};

use monet::{
    Html, Request, Router, Server,
    router::get,
    rt::time::sleep,
    rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

async fn page(_req: Request) -> Html<&'static str> {
    Html(include_str!("page.html"))
}

async fn slow(req: Request) -> String {
    sleep(Duration::from_millis(200)).await;
    let port = req.peer_addr().map_or(0, |addr| addr.port());
    format!("{:?} from port {port}\n", req.version())
}

/// The certificate in the PEM files that `TLS_CERT` and `TLS_KEY` name, or else a self-signed one.
fn certificate() -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    if let (Ok(cert), Ok(key)) = (env::var("TLS_CERT"), env::var("TLS_KEY")) {
        let chain = CertificateDer::pem_file_iter(&cert)
            .and_then(|certs| certs.collect())
            .unwrap_or_else(|e| panic!("cannot read {cert}: {e}"));
        let key =
            PrivateKeyDer::from_pem_file(&key).unwrap_or_else(|e| panic!("cannot read {key}: {e}"));
        return (chain, key);
    }
    let names = ["localhost", "127.0.0.1"].map(String::from);
    let certified = rcgen::generate_simple_self_signed(names).expect("the names are valid");
    let key = PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    (vec![certified.cert.der().clone()], key)
}

fn tls_config() -> ServerConfig {
    let (chain, key) = certificate();
    ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .expect("the key matches the certificate")
}

fn main() {
    tracing_subscriber::fmt().init();

    Server::new(|| Router::new().at("/", get(page)).at("/slow/{n}", get(slow)))
        .bind_tls("127.0.0.1:9443", tls_config())
        .bind("127.0.0.1:9527")
        .run();
}
