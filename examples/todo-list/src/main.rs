//! A todo list built with monet, minijinja and htmx. Pages are rendered on the server, and htmx
//! swaps in the fragments that each action returns, so the page needs no JavaScript of its own
//! beyond showing errors.
//!
//! The database is SQLite. On tokio it is reached through SeaORM, and on compio through Diesel,
//! whose blocking calls run in compio's thread pool. Both use the same table, so the same database
//! file works with either runtime.
//!
//! ```sh
//! cargo run -p todo-list                                          # tokio and SeaORM
//! cargo run -p todo-list --no-default-features --features compio  # compio and Diesel
//! ```
//!
//! Then open http://localhost:9527. The database is `examples/todo-list/todos.db`, unless the
//! `TODO_DB` environment variable names another file.
//!
//! Errors follow monet's error handling. A request that can't be read gets monet's own 4xx, a
//! title that fails validation gets a 422 that htmx shows next to its form, a todo that no longer
//! exists gets a 404, and a failure in the database or a template gets a 500 whose cause is only
//! logged. The page shows the text of any other error in a banner.

mod error;

#[cfg(not(feature = "compio"))]
#[path = "store_sea_orm.rs"]
mod store;

#[cfg(feature = "compio")]
#[path = "store_diesel.rs"]
mod store;

use minijinja::{Environment, Value, context, value::Serde};
use monet::{
    Form, Path, Request, Router, ServeDir, States, get, post,
    router::delete,
    types::{Html, Query},
};
use serde::{Deserialize, Serialize};
use tracing_subscriber::EnvFilter;

use crate::{error::AppError, store::Store};

/// Puts the database in WAL mode, in which readers never wait for a writer. The mode is stored in
/// the database file, so it is set once, before the workers open their connections. Changing it
/// needs an exclusive lock, which a busy timeout can't wait for, so it would fail if workers
/// opened their connections at the same time.
const JOURNAL_MODE: &str = "PRAGMA journal_mode = WAL";

/// The table that both stores use.
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS todos (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    done BOOLEAN NOT NULL DEFAULT FALSE
)";

const MAX_TITLE_LEN: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Filter {
    #[default]
    All,
    Active,
    Done,
}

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

/// The templates, parsed once per worker. Templates ending in `.html` escape their values.
struct Views(Environment<'static>);

impl Views {
    fn new() -> Self {
        let mut env = Environment::new();
        let templates = [
            ("index.html", include_str!("../templates/index.html")),
            ("todos.html", include_str!("../templates/todos.html")),
            ("item.html", include_str!("../templates/item.html")),
            ("edit.html", include_str!("../templates/edit.html")),
        ];
        for (name, source) in templates {
            env.add_template(name, source)
                .expect("the templates should be valid");
        }
        Self(env)
    }

    fn render(&self, name: &str, ctx: Value) -> Result<Html<String>, AppError> {
        Ok(Html(self.0.get_template(name)?.render(ctx)?))
    }
}

/// Every link and action carries the current filter, so a response can render the same view.
#[derive(Deserialize)]
struct View {
    #[serde(default)]
    filter: Filter,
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

async fn list(store: &Store, filter: Filter) -> Result<Value, AppError> {
    let todos = store.list(filter).await?;
    let Counts { left, done } = store.counts().await?;
    Ok(context! { todos => Serde(todos), filter => Serde(filter), left, done })
}

async fn render_list(
    store: &Store,
    views: &Views,
    filter: Filter,
) -> Result<Html<String>, AppError> {
    views.render("todos.html", list(store, filter).await?)
}

async fn index(req: Request, store: &Store, views: &Views) -> Result<Html<String>, AppError> {
    let Query(View { filter }) = req.query_params()?;
    views.render("index.html", list(store, filter).await?)
}

async fn add(req: Request, store: &Store, views: &Views) -> Result<Html<String>, AppError> {
    let Query(View { filter }) = req.query_params()?;
    let Form(TitleForm { title }) = req.into_form().await?;
    let title = valid_title(&title, "#form-error".to_owned())?;
    store.add(title).await?;
    render_list(store, views, filter).await
}

async fn show(req: Request, store: &Store, views: &Views) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    let Query(View { filter }) = req.query_params()?;
    let todo = store.get(id).await?.ok_or(AppError::NotFound)?;
    views.render(
        "item.html",
        context! { todo => Serde(todo), filter => Serde(filter) },
    )
}

async fn edit(req: Request, store: &Store, views: &Views) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    let Query(View { filter }) = req.query_params()?;
    let todo = store.get(id).await?.ok_or(AppError::NotFound)?;
    views.render(
        "edit.html",
        context! { todo => Serde(todo), filter => Serde(filter) },
    )
}

async fn rename(req: Request, store: &Store, views: &Views) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    let Query(View { filter }) = req.query_params()?;
    let Form(TitleForm { title }) = req.into_form().await?;
    let title = valid_title(&title, format!("#edit-error-{id}"))?;
    if !store.rename(id, title).await? {
        return Err(AppError::NotFound);
    }
    render_list(store, views, filter).await
}

async fn toggle(req: Request, store: &Store, views: &Views) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    let Query(View { filter }) = req.query_params()?;
    if !store.toggle(id).await? {
        return Err(AppError::NotFound);
    }
    render_list(store, views, filter).await
}

async fn remove(req: Request, store: &Store, views: &Views) -> Result<Html<String>, AppError> {
    let Path(TodoId { id }) = req.path()?;
    let Query(View { filter }) = req.query_params()?;
    if !store.delete(id).await? {
        return Err(AppError::NotFound);
    }
    render_list(store, views, filter).await
}

async fn clear_completed(
    req: Request,
    store: &Store,
    views: &Views,
) -> Result<Html<String>, AppError> {
    let Query(View { filter }) = req.query_params()?;
    store.clear_completed().await?;
    render_list(store, views, filter).await
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let db = std::env::var("TODO_DB")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/todos.db").to_owned());
    monet::block_on(store::migrate(&db)).expect("should create the database");

    // Each worker opens its own connection to the database, and parses the templates once.
    monet::Server::new(async move || {
        let store = Store::connect(&db)
            .await
            .expect("should connect to the database");
        let states = States::new().add(store).add(Views::new());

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
    .bind("127.0.0.10:9527")
    .run();
}
