use std::{sync::Arc, time::Duration};

use monet::{
    Html, Request, Router, Server, get,
    rt::time::sleep,
    rustls::{ServerConfig, crypto::ring, pki_types::PrivateKeyDer},
};

async fn page(_req: Request) -> Html<&'static str> {
    Html(include_str!("page.html"))
}

async fn slow(req: Request) -> String {
    sleep(Duration::from_millis(200)).await;
    let port = req.peer_addr().map_or(0, |addr| addr.port());
    format!("{:?} from port {port}\n", req.version())
}

fn tls_config() -> ServerConfig {
    let names = ["localhost", "127.0.0.1"].map(String::from);
    let certified = rcgen::generate_simple_self_signed(names).expect("the names are valid");
    let key = PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key)
        .expect("the key matches the certificate")
}

fn main() {
    tracing_subscriber::fmt().init();

    Server::new(|| Router::new().at("/", get(page)).at("/slow/{n}", get(slow)))
        .bind_tls("127.0.0.1:9443", tls_config())
        .bind("127.0.0.1:9527")
        .run();
}
