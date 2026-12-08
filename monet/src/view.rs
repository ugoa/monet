//! HTML pages from Jinja templates, with the `view` feature, which is on by default.
//!
//! A [`View`] loads every template in a directory. Add it to the state in the app factory, and
//! [`render!`](crate::render) renders a page with it, from any handler, middleware or task. The
//! templates use the Jinja syntax that [minijinja](https://docs.rs/minijinja) implements, with
//! `{% extends %}`, `{% include %}`, blocks, macros, loops and filters:
//!
//! ```no_run
//! use monet::{Html, RenderError, Request, Router, Server, State, View, get, render};
//!
//! async fn hello(req: Request) -> Result<Html, RenderError> {
//!     let name = req.uri().query().unwrap_or("world");
//!     render!("hello.html", name)
//! }
//!
//! // Loaded once, before the server starts, and shared by every worker.
//! let view = View::new("templates");
//! Server::new(move || {
//!     let router = Router::new().at("/", get(hello));
//!     (router, State::new().add(view.clone()))
//! })
//! .bind("127.0.0.1:8080")
//! .run();
//! ```

use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use minijinja::{
    Environment, Value,
    value::{Serde, merge_maps},
};
use serde::Serialize;

use crate::{
    Html, ResponseFut,
    error::{RenderError, RenderErrorKind},
};

/// The templates of an app, loaded from a directory and ready to render.
///
/// Add it to the state in the app factory, and [`render!`](crate::render) uses it. Cloning it is
/// cheap, and the clones share the templates, so it can be built once and added to every worker's
/// state.
///
/// A template is named by its path in the directory, with `/` between folders, such as
/// `index.html` or `partials/nav.html`; those are the names that `render!`, `{% extends %}` and
/// `{% include %}` take. Values in a template whose name ends in `.html`, `.htm` or `.xml` are
/// HTML-escaped, so text from users is safe to show; the `safe` filter marks a value that is
/// already HTML.
#[derive(Clone, Debug)]
pub struct View(Arc<Environment<'static>>);

impl View {
    /// Loads and checks every template in `dir` and its folders, skipping files and folders whose
    /// names start with `.`. A relative `dir` is relative to the directory the process runs in,
    /// which differs between `cargo run` and a deployment; to find templates next to the crate's
    /// sources, build the path with `concat!(env!("CARGO_MANIFEST_DIR"), "/templates")`.
    ///
    /// # Panics
    ///
    /// If `dir` can't be read, or a template isn't UTF-8 or has a syntax error, so that a broken
    /// template stops the server at startup rather than failing its first request. The message
    /// names the absolute path, and for a syntax error, the template and the line.
    pub fn new(dir: impl AsRef<Path>) -> Self {
        let dir = std::path::absolute(dir.as_ref()).unwrap_or_else(|_| dir.as_ref().to_owned());
        let mut files = Vec::new();
        if let Err(err) = find_templates(&dir, &dir, &mut files) {
            panic!("can't read the templates in {}: {err}", dir.display());
        }
        files.sort();

        let mut env = Environment::new();
        for (name, path) in files {
            let source = fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("can't read the template {}: {err}", path.display()));
            if let Err(err) = env.add_template_owned(name, source) {
                panic!("the template {} is invalid: {err}", path.display());
            }
        }
        Self(Arc::new(env))
    }

    fn render(&self, name: &str, ctx: Value) -> Result<Html, RenderError> {
        let template = self.0.get_template(name).map_err(RenderError::template)?;
        let page = template.render(ctx).map_err(RenderError::template)?;
        Ok(Html(page))
    }
}

/// Loads the templates in `templates`, in the directory the process runs in.
impl Default for View {
    fn default() -> Self {
        Self::new("templates")
    }
}

/// Adds the files in `dir` to `out`, each with its name relative to `root`.
fn find_templates(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let hidden = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'));
        if hidden {
            continue;
        }
        if path.is_dir() {
            find_templates(root, &path, out)?;
        } else {
            let relative = path.strip_prefix(root).unwrap_or(&path);
            let parts: Vec<_> = relative.iter().map(|part| part.to_string_lossy()).collect();
            out.push((parts.join("/"), path));
        }
    }
    Ok(())
}

thread_local! {
    /// The `View` in the state of the worker that runs on this thread, which `render!` uses.
    static CURRENT: RefCell<Option<View>> = const { RefCell::new(None) };
}

/// Makes `view` the one that `render!` uses on this thread.
pub(crate) fn enter(view: Option<View>) {
    CURRENT.set(view);
}

/// Makes `view` the current one each time `fut` is polled. Several `TestClient`s can share a
/// thread, and the requests of each one must render with its own `View`.
pub(crate) fn scoped(view: Option<View>, mut fut: ResponseFut<'_>) -> ResponseFut<'_> {
    Box::pin(std::future::poll_fn(move |cx| {
        enter(view.clone());
        fut.as_mut().poll(cx)
    }))
}

/// The variables that [`render!`](crate::render) collects: the named ones, and the fields of the
/// values after `..`.
#[doc(hidden)]
#[derive(Default)]
pub struct Context {
    vars: BTreeMap<&'static str, Value>,
    bases: Vec<Value>,
}

impl Context {
    pub fn var(mut self, name: &'static str, value: impl Serialize) -> Self {
        self.vars.insert(name, Value::from(Serde(value)));
        self
    }

    pub fn base(mut self, value: impl Serialize) -> Self {
        self.bases.push(Value::from(Serde(value)));
        self
    }

    /// The named variables come last, so they win over a field of the same name: in a merge, the
    /// last map that has a key wins.
    fn into_value(self) -> Value {
        let vars = Value::from(self.vars);
        if self.bases.is_empty() {
            vars
        } else {
            merge_maps(self.bases.into_iter().chain([vars]))
        }
    }
}

#[doc(hidden)]
pub fn render(name: &str, ctx: Context) -> Result<Html, RenderError> {
    CURRENT.with_borrow(|view| match view {
        Some(view) => view.render(name, ctx.into_value()),
        None => Err(RenderError(RenderErrorKind::NoView)),
    })
}

/// Renders a template with the [`View`] in the worker's state, and returns
/// `Result<Html, RenderError>`, which a handler can return as it is:
///
/// ```no_run
/// use monet::{Html, RenderError, Request, render};
///
/// async fn about(_req: Request) -> Result<Html, RenderError> {
///     render!("about.html")
/// }
/// ```
///
/// The template's name comes first, and its variables follow:
///
/// - a name alone, such as `todos`, passes the variable of that name;
/// - `name => value` passes any value under that name;
/// - `..value` passes the fields of a struct, or the entries of a map, as variables. A named
///   variable wins over a field of the same name, as in Rust's struct update syntax.
///
/// Each value can be anything that implements `Serialize`:
///
/// ```no_run
/// use monet::{Html, RenderError, Request, render};
///
/// #[derive(serde::Serialize)]
/// struct Todo {
///     title: String,
///     done: bool,
/// }
///
/// #[derive(serde::Serialize)]
/// struct Profile {
///     name: String,
///     posts: u32,
/// }
///
/// async fn todos(_req: Request) -> Result<Html, RenderError> {
///     let todos = vec![Todo { title: "write docs".into(), done: false }];
///     render!("todos.html", todos, title => "My todos")
/// }
///
/// async fn profile(_req: Request) -> Result<Html, RenderError> {
///     let profile = Profile { name: "ann".into(), posts: 3 };
///     // The template sees `{{ name }}`, `{{ posts }}` and `{{ title }}`.
///     render!("profile.html", ..profile, title => "Profile")
/// }
/// ```
///
/// A handler that can also fail in other ways returns monet's
/// [`Result`](crate::response::Result), and converts the error with `?`:
///
/// ```no_run
/// use monet::{Form, Html, Request, render, response::Result};
///
/// #[derive(serde::Deserialize)]
/// struct Signup {
///     name: String,
/// }
///
/// async fn signup(req: Request) -> Result<Html> {
///     let Form(Signup { name }) = req.into_form().await?;
///     Ok(render!("welcome.html", name)?)
/// }
/// ```
///
/// It renders on a worker's thread, so it works in handlers, middleware and background tasks, but
/// not in `main` or a server job. On a worker without a `View`, it returns an error that says the
/// `View` is missing.
#[macro_export]
macro_rules! render {
    ($name:expr $(, $($vars:tt)*)?) => {
        $crate::view::render($name, $crate::__view_vars!($crate::view::Context::default(); $($($vars)*)?))
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __view_vars {
    ($ctx:expr;) => {
        $ctx
    };
    ($ctx:expr; ..$value:expr $(, $($rest:tt)*)?) => {
        $crate::__view_vars!($ctx.base($value); $($($rest)*)?)
    };
    ($ctx:expr; $name:ident => $value:expr $(, $($rest:tt)*)?) => {
        $crate::__view_vars!($ctx.var(stringify!($name), $value); $($($rest)*)?)
    };
    ($ctx:expr; $name:ident $(, $($rest:tt)*)?) => {
        $crate::__view_vars!($ctx.var(stringify!($name), $name); $($($rest)*)?)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_the_templates() {
        let view = View::new("test-files/foo");
        let clone = view.clone();
        assert!(Arc::ptr_eq(&view.0, &clone.0));
    }
}
