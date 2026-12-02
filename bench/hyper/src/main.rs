//! The benchmark endpoints on plain hyper, with no framework, as the upper bound: routing is a
//! `match` on the path, and nothing is boxed that hyper doesn't box itself.

use std::convert::Infallible;

use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{CONTENT_TYPE, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde::Serialize;

#[derive(Serialize)]
struct Message {
    message: &'static str,
}

fn with_type(body: impl Into<Bytes>, content_type: &'static str) -> Response<Full<Bytes>> {
    let mut resp = Response::new(Full::new(body.into()));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp
}

async fn serve(req: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = req.uri().path();
    let resp = match (req.method(), path) {
        (&Method::GET, "/plaintext") => with_type("Hello, World!", "text/plain; charset=utf-8"),
        (&Method::GET, "/json") => {
            let body = serde_json::to_vec(&Message {
                message: "Hello, World!",
            })
            .unwrap();
            with_type(body, "application/json")
        }
        (&Method::GET, _) if path.starts_with("/users/") => {
            match path["/users/".len()..].parse::<u32>() {
                Ok(id) => with_type(format!("user {id}"), "text/plain; charset=utf-8"),
                Err(_) => status(StatusCode::BAD_REQUEST),
            }
        }
        (&Method::POST, "/echo") => match req.into_body().collect().await {
            Ok(body) => with_type(body.to_bytes(), "application/octet-stream"),
            Err(_) => status(StatusCode::BAD_REQUEST),
        },
        _ => status(StatusCode::NOT_FOUND),
    };
    Ok(resp)
}

fn status(status: StatusCode) -> Response<Full<Bytes>> {
    let mut resp = Response::new(Full::new(Bytes::new()));
    *resp.status_mut() = status;
    resp
}

fn arg(name: &str, default: &str) -> String {
    let args: Vec<String> = std::env::args().collect();
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map_or_else(|| default.to_owned(), |pair| pair[1].clone())
}

fn main() {
    let host = arg("--host", "127.0.0.1");
    let port: u16 = arg("--port", "8080").parse().unwrap();
    let workers: usize = arg("--workers", "4").parse().unwrap();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let listener = tokio::net::TcpListener::bind((host.as_str(), port))
                .await
                .unwrap();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                tokio::spawn(async move {
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service_fn(serve))
                        .await;
                });
            }
        });
}
