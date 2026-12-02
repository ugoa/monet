//! A todo list built with SQLite, minijinja and htmx.
//!
//! On tokio it reaches the database through SeaORM, and on compio through Diesel. Both use the same
//! table, so the same database file works with either runtime.
//!
//! ```sh
//! cd examples/sqlite-minijinja-htmx-template
//! cargo run                                           # tokio and SeaORM
//! cargo run --no-default-features --features compio   # compio and Diesel
//! ```
//!
//! Then visit http://127.0.0.1:9527

mod error;

#[cfg(not(feature = "compio"))]
#[path = "store_seaorm.rs"]
mod store;

#[cfg(feature = "compio")]
#[path = "store_diesel.rs"]
mod store;

use monet::{
    Form, Path, Request, Router, ServeDir, States, View, get, post, render, router::delete,
    types::Html,
};
use serde::{Deserialize, Serialize};
use tracing_subscriber::EnvFilter;

use crate::{error::AppError, store::Store};

/// Puts the database in WAL mode, in which readers never wait for a writer. The mode is stored in
/// the database file, so it is set once, before the workers open their connections. Changing it
/// needs an exclusive lock, which a busy timeout can't wait for, so it would fail if workers
/// opened their connections at the same time.
const JOURNAL_MODE: &str = "pragma journal_mode = wal";

/// The table that both stores use.
const SCHEMA: &str = "create table if not exists todos (
    id integer primary key autoincrement,
    title text not null,
    done boolean not null default false
)";

const MAX_TITLE_LEN: usize = 200;

#[derive(Debug, Serialize)]
struct Todo {
    id: i32,
    title: String,
    done: bool,
}

struct Counts {
    left: u64,
    done: u64,
}

#[derive(Deserialize)]
struct TodoId {
    id: i32,
}

#[derive(Deserialize)]
struct TitleForm {
    title: String,
}

/// Trims the title and checks it. `error_target` is the element that shows the error.
fn valid_title(title: &str, error_target: String) -> Result<String, AppError> {
    let title = title.trim();
    let message = if title.is_empty() {
        "A todo needs a title."
    } else if title.chars().count() > MAX_TITLE_LEN {
        "A title can have at most 200 characters."
    } else {
        return Ok(title.to_owned());
    };
    Err(AppError::InvalidTitle {
        message,
        error_target,
    })
}

/// What the list templates show. Both `index.html` and `todos.html` take it, so it's a struct
/// that `View::render` passes as it is; each field becomes a variable, such as `{{ left }}`.
#[derive(Serialize)]
struct TodoList {
    todos: Vec<Todo>,
    left: u64,
    done: u64,
}

async fn list(store: &Store) -> Result<TodoList, AppError> {
    let todos = store.list().await?;
    let Counts { left, done } = store.counts().await?;
    Ok(TodoList { todos, left, done })
}

async fn render_list(store: &Store, view: &View) -> Result<Html<String>, AppError> {
    Ok(view.render("todos.html", list(store).await?)?)
}

async fn index(_req: Request, store: &Store, view: &View) -> Result<Html<String>, AppError> {
    Ok(view.render("index.html", list(store).await?)?)
}

async fn add(req: Request, store: &Store, view: &View) -> Result<Html<String>, AppError> {
    let Form(TitleForm { title }) = req.into_form().await?;
    let title = valid_title(&title, "#form-error".to_owned())?;
    store.add(title).await?;
    render_list(store, view).await
}

async fn show(req: Request, store: &Store, view: &View) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    let todo = store.get(id).await?.ok_or(AppError::NotFound)?;
    // A single variable, which `render!` names after itself: the template sees `{{ todo }}`.
    Ok(render!(view, "item.html", todo)?)
}

async fn edit(req: Request, store: &Store, view: &View) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    let todo = store.get(id).await?.ok_or(AppError::NotFound)?;
    Ok(render!(view, "edit.html", todo)?)
}

async fn rename(req: Request, store: &Store, view: &View) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    let Form(TitleForm { title }) = req.into_form().await?;
    let title = valid_title(&title, format!("#edit-error-{id}"))?;
    if !store.rename(id, title).await? {
        return Err(AppError::NotFound);
    }
    render_list(store, view).await
}

async fn toggle(req: Request, store: &Store, view: &View) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    if !store.toggle(id).await? {
        return Err(AppError::NotFound);
    }
    render_list(store, view).await
}

async fn remove(req: Request, store: &Store, view: &View) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    if !store.delete(id).await? {
        return Err(AppError::NotFound);
    }
    render_list(store, view).await
}

async fn clear_completed(
    _req: Request,
    store: &Store,
    view: &View,
) -> Result<Html<String>, AppError> {
    store.clear_completed().await?;
    render_list(store, view).await
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let db = std::env::var("TODO_DB")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/todos.db").to_owned());
    monet::block_on(store::migrate(&db)).expect("should create the database");

    // The templates are loaded once, and each worker shares them. Each worker opens its own
    // connection to the database.
    let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));
    monet::Server::new(async move || {
        let store = Store::connect(&db)
            .await
            .expect("should connect to the database");
        let states = States::new().add(store).add(view.clone());

        let assets = concat!(env!("CARGO_MANIFEST_DIR"), "/static");

        let router = Router::new()
            .at("/", get(index))
            .at("/todos", post(add))
            .at("/todos/{id}", get(show).put(rename).delete(remove))
            .at("/todos/{id}/edit", get(edit))
            .at("/todos/{id}/toggle", post(toggle))
            .at("/completed", delete(clear_completed))
            .serve_dir("/static", ServeDir::new(assets));

        (router, states)
    })
    .bind("127.0.0.1:9527")
    .run();
}
