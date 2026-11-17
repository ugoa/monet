use std::net::SocketAddr;

use monet::{Error, Path, Request, Router, get};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Expected {
    id: i32,
    name: String,
}

async fn parse_path(_: &(), req: Request) -> Result<String, Error> {
    let path: Path<Expected> = req.path()?;
    Ok(format!("Received id: {}, name: {}", path.id, path.name))
}

// curl http://0.0.0.0:9527/wild/8797/card/larry.
// Expect: Received id: 8797, name: larry
fn main() {
    let addr: SocketAddr = ([0, 0, 0, 0], 9527).into();
    println!("Server running at: {}", addr);

    monet::run(addr, async || {
        ((), {
            Router::new().at("/wild/{id}/card/{*name}", get(parse_path))
        })
    });
}
