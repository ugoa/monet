use std::{
    cell::{Cell, RefCell},
    sync::Arc,
    time::Duration,
};

use http::{Method, StatusCode, header};
use monet::{
    Html, IntoResponse, Json, Next, Request, Response, Router, State, middleware::Cors,
    response::Result, router::get,
};
use serde::{Deserialize, Serialize};

const PAGE: &str = include_str!("page.html");

/// Kept by the only worker, so every request sees the same note.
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

fn main() {
    tracing_subscriber::fmt().init();

    let cors = Cors::new()
        .allow_origins(["http://localhost:9527"])
        // GET, HEAD and POST are allowed by default.
        .allow_methods([Method::PUT])
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
        .expose_headers([header::ETAG])
        .max_age(Duration::from_secs(10));

    monet::Server::new(move || {
        let api = Router::new()
            .at("/api/note", get(read).put(write))
            .wrap(require_token)
            // Outside `require_token`, since a preflight carries no token.
            .wrap(cors.clone());
        let router = Router::new().at("/", get(page)).merge(api);
        (router, State::new().add(Note::default()))
    })
    .workers(1)
    .bind("127.0.0.1:9527")
    .run();
}
