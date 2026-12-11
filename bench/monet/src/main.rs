//! The benchmark endpoints on monet, on tokio or, with the `compio` feature, on compio. With the
//! `tls` feature, they are served over HTTPS.

use monet::{Json, Path, Request, Router, Server, response::Result, router::{get, post}};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct Message {
    message: &'static str,
}

#[derive(Deserialize)]
struct User {
    id: u32,
}

async fn plaintext(_req: Request) -> &'static str {
    "Hello, World!"
}

async fn json(_req: Request) -> Json<Message> {
    Json(Message {
        message: "Hello, World!",
    })
}

async fn user(req: Request) -> Result<String> {
    let Path(User { id }) = req.path()?;
    Ok(format!("user {id}"))
}

async fn echo(req: Request) -> Result<monet::Body> {
    Ok(req.into_bytes().await?.into())
}

fn arg(name: &str, default: &str) -> String {
    let args: Vec<String> = std::env::args().collect();
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map_or_else(|| default.to_owned(), |pair| pair[1].clone())
}

#[cfg(feature = "tls")]
fn tls_config() -> monet::rustls::ServerConfig {
    use monet::rustls::{ServerConfig, crypto::ring, pki_types::PrivateKeyDer};
    let names = ["localhost", "127.0.0.1"].map(String::from);
    let certified = rcgen::generate_simple_self_signed(names).unwrap();
    let key = PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    ServerConfig::builder_with_provider(std::sync::Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key)
        .unwrap()
}

fn main() {
    let host = arg("--host", "127.0.0.1");
    let port: u16 = arg("--port", "8080").parse().unwrap();
    let workers: usize = arg("--workers", "4").parse().unwrap();
    let server = Server::new(|| {
        Router::new()
            .at("/plaintext", get(plaintext))
            .at("/json", get(json))
            .at("/users/{id}", get(user))
            .at("/echo", post(echo))
    });
    #[cfg(feature = "tls")]
    let server = server.bind_tls((host.as_str(), port), tls_config());
    #[cfg(not(feature = "tls"))]
    let server = server.bind((host.as_str(), port));
    server.workers(workers).run();
}
