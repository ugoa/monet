use std::net::SocketAddr;

use http::HeaderValue;
use monet::{Chain, Request, Response, Router, get};

async fn endpoint(_: &(), _req: Request) -> &'static str {
    println!("endpoint");
    "endpoint"
}

async fn inner(_: &(), req: Request, chain: Chain<'_, ()>) -> Response {
    println!("inner");
    chain.next(req).await
}

async fn outer(_: &(), req: Request, chain: Chain<'_, ()>) -> Response {
    println!("outer");
    chain.next(req).await
}

async fn outmost(_: &(), req: Request, chain: Chain<'_, ()>) -> Response {
    println!("outmost");

    let mut resp = chain.next(req).await;
    resp.headers_mut()
        .insert("mark", HeaderValue::from_static("modified"));
    resp
}

fn main() {
    let addr: SocketAddr = ([0, 0, 0, 0], 9527).into();
    println!("Server running at: {}", addr);

    monet::run(addr, async || {
        ((), {
            Router::new()
                .at("/", get(endpoint))
                .wrap_by(inner)
                .wrap_by(outer)
                .wrap_by(outmost)
        })
    });
}
