use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

use http::{Method, StatusCode, header};
use monet::{
    Cors, IntoResponse, Json, Next, Request, Response, Router, States, common::Html, get,
    response::Result,
};
use serde::{Deserialize, Serialize};

const PAGE: &str = include_str!("page.html");

/// The note, kept by the only worker, so that every request sees the same one.
#[derive(Default)]
struct Note {
    text: RefCell<String>,
    version: Cell<u32>,
}

#[derive(Serialize, Deserialize)]
struct NoteBody {
    text: String,
}

async fn page(_req: Request) -> Html<&'static str> {
    Html(PAGE)
}

fn note_response(note: &Note) -> Response {
    let etag = format!("\"{}\"", note.version.get());
    let body = NoteBody {
        text: note.text.borrow().clone(),
    };
    ([(header::ETAG, etag)], Json(body)).into_response()
}

async fn read(_req: Request, note: &Note) -> Response {
    note_response(note)
}

async fn write(req: Request, note: &Note) -> Result<Response> {
    let Json(body) = req.into_json::<NoteBody>().await?;
    *note.text.borrow_mut() = body.text;
    note.version.set(note.version.get() + 1);
    Ok(note_response(note))
}

/// Anyone may read the note, but changing it takes the token.
async fn require_token(req: Request, next: Next<'_>) -> Response {
    let reads = matches!(*req.method(), Method::GET | Method::HEAD);
    let token = req.headers().get(header::AUTHORIZATION);
    if reads || token.is_some_and(|token| token == "Bearer secret") {
        next.run(req).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

/// Logs each request with its origin, to show the preflights that the browser sends.
async fn log(req: Request, next: Next<'_>) -> Response {
    let line = format!(
        "{} {} from {}",
        req.method(),
        req.uri().path(),
        req.headers()
            .get(header::ORIGIN)
            .and_then(|origin| origin.to_str().ok())
            .unwrap_or("no origin"),
    );
    let resp = next.run(req).await;
    println!("{line}: {}", resp.status());
    resp
}

fn main() {
    tracing_subscriber::fmt().init();

    let cors = Cors::new()
        .allow_origins(["http://localhost:9527"])
        // GET, HEAD and POST are always allowed.
        .allow_methods([Method::PUT])
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
        .expose_headers([header::ETAG])
        .max_age(Duration::from_secs(10));

    monet::Server::new(move || {
        let api = Router::new()
            .at("/api/note", get(read).put(write))
            .wrap(require_token)
            // After `require_token`, so that `Cors` runs first. A preflight never carries the
            // token, so `require_token` would reject it.
            .wrap(cors.clone())
            .wrap(log);
        let router = Router::new().at("/", get(page)).merge(api);
        (router, States::new().add(Note::default()))
    })
    .workers(1)
    .bind("127.0.0.1:9527")
    .run();
}
