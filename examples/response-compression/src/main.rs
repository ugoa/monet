use http::header;
use monet::{Compression, IntoResponse, Json, Request, Response, Router, get};
use serde::Serialize;

#[derive(Serialize)]
struct Reading {
    id: u32,
    sensor: String,
    celsius: f32,
}

/// 48,000 bytes of text that repeats, so it compresses well.
async fn report(_req: Request) -> String {
    (1..=1000)
        .map(|n| format!("Line {n:04}: all systems are working as expected.\n"))
        .collect()
}

async fn readings(_req: Request) -> Json<Vec<Reading>> {
    let readings = (0..500)
        .map(|id| Reading {
            id,
            sensor: format!("sensor-{}", id % 8),
            celsius: 20.0 + (id % 10) as f32 / 10.0,
        })
        .collect();
    Json(readings)
}

/// Smaller than `min_size`, so it goes out as it is.
async fn hello(_req: Request) -> &'static str {
    "Hello, world!\n"
}

/// An image is compressed already, so `Compression` leaves it alone, whatever its size.
async fn image(_req: Request) -> Response {
    ([(header::CONTENT_TYPE, "image/png")], vec![0u8; 8 * 1024]).into_response()
}

fn main() {
    tracing_subscriber::fmt().init();

    monet::Server::new(|| {
        Router::new()
            .at("/report", get(report))
            .at("/readings", get(readings))
            .at("/hello", get(hello))
            .at("/image", get(image))
            .wrap(Compression::new())
    })
    .bind("127.0.0.1:9527")
    .run();
}
