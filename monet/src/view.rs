//! HTML pages and other text from Jinja templates, with the `view` feature, which is on by default.
//!
//! A [`View`] loads every template in a directory. Add it to the state in the app factory, and
//! [`render!`](crate::render) renders a page with it, from any handler, middleware or task. The
//! templates use the Jinja syntax that [minijinja](https://docs.rs/minijinja) implements, with
//! `{% extends %}`, `{% include %}`, blocks, macros, loops and filters:
//!
//! ```no_run
//! use monet::{Page, Request, Router, Server, State, View, get, render};
//!
//! async fn hello(req: Request) -> Page {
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

use std::{cell::RefCell, collections::BTreeMap, fs, path::Path, sync::Arc};

use http::{HeaderValue, header::CONTENT_TYPE};
use mime::Mime;
use minijinja::{
    AutoEscape, Environment, Value,
    value::{Serde, merge_maps},
};
use serde::Serialize;
use walkdir::WalkDir;

use crate::{
    IntoResponse, NEVER_FAIL, Response, ResponseFut,
    error::{RenderError, RenderErrorKind},
};

pub type Page = Result<Rendered, RenderError>;

#[derive(Clone, Debug)]
#[must_use]
pub struct Rendered {
    text: String,
    content_type: Mime,
}

impl Rendered {
    /// The text alone, such as for the body of an email.
    pub fn into_string(self) -> String {
        self.text
    }
}

impl IntoResponse for Rendered {
    fn into_response(self) -> Response {
        let content_type = if self.content_type.type_() == mime::TEXT {
            HeaderValue::try_from(format!("{}; charset=utf-8", self.content_type))
        } else {
            HeaderValue::from_str(self.content_type.as_ref())
        };
        let content_type = content_type.expect(NEVER_FAIL);
        ([(CONTENT_TYPE, content_type)], self.text).into_response()
    }
}

/// The templates of an app, loaded from a directory and ready to render.
///
/// Add it to the state in the app factory, and [`render!`](crate::render) uses it. Cloning it is
/// cheap, and the clones share the templates, so it can be built once and added to every worker's
/// state.
///
/// A template is named by its path in the directory, with `/` between folders, such as
/// `index.html` or `partials/nav.html`; those are the names that `render!`, `{% extends %}` and
/// `{% include %}` take.
///
/// The name also decides the content type, and whether values are escaped. The last extension with
/// a known type counts, so `home.html.j2` is the same as `home.html`, and a name without one is
/// HTML:
///
/// | Name | Content type | Values |
/// |---|---|---|
/// | `login.html`, `login.j2`, `login` | `text/html` | escaped |
/// | `sitemap.xml`, `feed.rss`, `logo.svg` | the XML type of the extension | escaped |
/// | `robots.txt`, `users.csv` | the type of the extension | as they are |
///
/// Escaping makes text from users safe to show; the `safe` filter marks a value that is already
/// HTML. An included template is escaped by its own name, not by that of the page.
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
        if let Err(err) = fs::read_dir(&dir) {
            panic!("can't read the templates in {}: {err}", dir.display());
        }

        let mut env = Environment::new();
        env.set_auto_escape_callback(|name| {
            if is_markup(&content_type(name)) {
                AutoEscape::Html
            } else {
                AutoEscape::None
            }
        });
        let entries = WalkDir::new(&dir)
            .min_depth(1)
            .follow_links(true)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| !is_hidden(entry.path()));
        for entry in entries {
            let entry = match entry {
                Ok(entry) if entry.file_type().is_dir() => continue,
                Ok(entry) => entry,
                Err(err) if err.path().is_some_and(is_hidden) => continue,
                Err(err) => match err.io_error() {
                    Some(cause) => panic!("{err}: {cause}"),
                    None => panic!("{err}"),
                },
            };
            let path = entry.path();
            let parts: Vec<_> = entry
                .relative_path()
                .iter()
                .map(|part| part.to_string_lossy())
                .collect();
            let name = parts.join("/");
            let source = fs::read_to_string(path)
                .unwrap_or_else(|err| panic!("can't read the template {}: {err}", path.display()));
            if let Err(err) = env.add_template_owned(name, source) {
                panic!("the template {} is invalid: {err}", path.display());
            }
        }
        Self(Arc::new(env))
    }

    fn render(&self, name: &str, ctx: Value) -> Page {
        let template = self.0.get_template(name).map_err(RenderError::template)?;
        let text = template.render(ctx).map_err(RenderError::template)?;
        Ok(Rendered {
            text,
            content_type: content_type(name),
        })
    }
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

/// The type of the last extension in a template's name that has a known one, or else HTML.
/// Escaping depends on it too, so that a template sent as HTML always escapes its own values.
fn content_type(name: &str) -> Mime {
    let file_name = name.rsplit('/').next().unwrap_or(name);
    let (_, extensions) = file_name.split_once('.').unwrap_or_default();
    extensions
        .rsplit('.')
        .find_map(|extension| mime_guess::from_ext(extension).first())
        .unwrap_or(mime::TEXT_HTML)
}

/// Whether a browser reads this type as HTML or XML, where an unescaped value could add a script.
fn is_markup(content_type: &Mime) -> bool {
    [mime::HTML, mime::XML].contains(&content_type.subtype())
        || content_type.suffix() == Some(mime::XML)
}

/// Loads the templates in `templates`, in the directory the process runs in.
impl Default for View {
    fn default() -> Self {
        Self::new("templates")
    }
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
pub fn render(name: &str, ctx: Context) -> Page {
    CURRENT.with_borrow(|view| match view {
        Some(view) => view.render(name, ctx.into_value()),
        None => Err(RenderError(RenderErrorKind::NoView)),
    })
}

/// Renders a template with the [`View`] in the worker's state, and returns a [`Page`], which is a
/// `Result<Rendered, RenderError>` that a handler can return as it is:
///
/// ```no_run
/// use monet::{Page, Request, render};
///
/// async fn about(_req: Request) -> Page {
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
/// use monet::{Page, Request, render};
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
/// async fn todos(_req: Request) -> Page {
///     let todos = vec![Todo { title: "write docs".into(), done: false }];
///     render!("todos.html", todos, title => "My todos")
/// }
///
/// async fn profile(_req: Request) -> Page {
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
/// use monet::{Form, Rendered, Request, render, response::Result};
///
/// #[derive(serde::Deserialize)]
/// struct Signup {
///     name: String,
/// }
///
/// async fn signup(req: Request) -> Result<Rendered> {
///     let Form(Signup { name }) = req.into_form().await?;
///     Ok(render!("welcome.html", name)?)
/// }
/// ```
///
/// The template's name decides the content type, as [`View`] describes, so other formats work the
/// same way. [`Rendered::into_string`] gives the text alone:
///
/// ```no_run
/// use monet::{Page, RenderError, Request, render};
///
/// async fn sitemap(_req: Request) -> Page {
///     render!("sitemap.xml", urls => ["https://example.com/", "https://example.com/about"])
/// }
///
/// fn welcome_mail(name: &str) -> Result<String, RenderError> {
///     Ok(render!("welcome.txt", name)?.into_string())
/// }
/// ```
///
/// It renders on a worker's thread, so it works in handlers, middleware and background tasks, but
/// not in `main` or a server job. The startup check can't see it, so a worker without a `View` only
/// fails when it renders, with an error that says the `View` is missing.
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
