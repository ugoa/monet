//! HTML pages from Jinja templates, with the `view` feature, which is on by default.
//!
//! A [`View`] loads every template in a directory. Add it to the states in the app factory, and
//! [`render!`](crate::render) renders a page with it, from any handler, middleware or job. The
//! templates use the Jinja syntax that [minijinja](https://docs.rs/minijinja) implements, with
//! `{% extends %}`, `{% include %}`, blocks, macros, loops and filters:
//!
//! ```no_run
//! use monet::{Request, Router, Server, States, View, get, render};
//! use monet::{response::Result, types::Html};
//!
//! async fn hello(req: Request) -> Result<Html> {
//!     let name = req.uri().query().unwrap_or("world");
//!     Ok(render!("hello.html", name)?)
//! }
//!
//! // Loaded once, before the server starts, and shared by every worker.
//! let view = View::new("templates");
//! Server::new(move || {
//!     let router = Router::new().at("/", get(hello));
//!     (router, States::new().add(view.clone()))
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
    ResponseFut,
    error::{RenderError, RenderErrorKind},
    types::Html,
};

/// The templates of an app, loaded from a directory and ready to render.
///
/// Add it to the states in the app factory, and [`render!`](crate::render) uses it. Cloning it is
/// cheap, and the clones share the templates, so it can be built once and added to every worker's
/// states.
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
    /// The `View` in the states of the worker that runs on this thread, which `render!` uses.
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

/// Renders a template with the [`View`] in the worker's states, and returns
/// `Result<Html, RenderError>`.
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
/// use monet::{Request, render, response::Result, types::Html};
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
/// async fn todos(_req: Request) -> Result<Html> {
///     let todos = vec![Todo { title: "write docs".into(), done: false }];
///     Ok(render!("todos.html", todos, title => "My todos")?)
/// }
///
/// async fn profile(_req: Request) -> Result<Html> {
///     let profile = Profile { name: "ann".into(), posts: 3 };
///     // The template sees `{{ name }}`, `{{ posts }}` and `{{ title }}`.
///     Ok(render!("profile.html", ..profile, title => "Profile")?)
/// }
///
/// async fn about(_req: Request) -> Result<Html> {
///     Ok(render!("about.html")?)
/// }
/// ```
///
/// It renders on a worker's thread, so it works in handlers, middleware and background jobs, but
/// not in `main` or an `on_ready` job. The startup check can't see it, so a worker without a
/// `View` only fails when it renders, with an error that says the `View` is missing.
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
    use std::sync::atomic::{AtomicU32, Ordering};

    use http::{Method, StatusCode, header};
    use serde::Serialize;

    use super::*;
    use crate::{
        Request, Router, States, Worker, block_on, get, post,
        response::Result,
        test::{TestClient, text},
    };

    /// A directory of templates that's removed at the end of the test.
    struct Views(PathBuf);

    impl Views {
        fn new(files: &[(&str, &str)]) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "monet-view-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            for (name, source) in files {
                let path = dir.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, source).unwrap();
            }
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// Loads the templates, and makes them the ones that `render!` uses on this thread.
        fn enter(&self) {
            enter(Some(View::new(&self.0)));
        }
    }

    impl Drop for Views {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn panic_message(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let payload = std::panic::catch_unwind(f).unwrap_err();
        payload
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default()
    }

    #[derive(Serialize)]
    struct Todo {
        title: &'static str,
        done: bool,
    }

    #[test]
    fn a_handler_renders_a_page_with_the_workers_view() {
        let dir = Views::new(&[
            (
                "base.html",
                "<title>{% block title %}{% endblock %}</title>{% block body %}{% endblock %}",
            ),
            (
                "todos/list.html",
                "{% extends \"base.html\" %}{% block title %}{{ owner }}{% endblock %}\
                 {% block body %}{% for todo in todos %}{% include \"todos/item.html\" %}{% endfor %}{% endblock %}",
            ),
            (
                "todos/item.html",
                "<li>{{ todo.title }}{% if todo.done %} (done){% endif %}</li>",
            ),
        ]);
        async fn list(_: Request) -> Result<Html> {
            let todos = vec![
                Todo {
                    title: "write docs",
                    done: true,
                },
                Todo {
                    title: "ship",
                    done: false,
                },
            ];
            Ok(render!("todos/list.html", todos, owner => "ann")?)
        }
        let states = States::new().add(View::new(&dir.0));
        let client = TestClient::new((Router::new().at("/", get(list)), states));

        block_on(async {
            let resp = client.request(Method::GET, "/").await;
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(
                resp.headers()[header::CONTENT_TYPE],
                "text/html; charset=utf-8"
            );
            assert_eq!(
                text(resp).await,
                "<title>ann</title><li>write docs (done)</li><li>ship</li>"
            );
        });
    }

    #[test]
    fn the_fields_of_a_struct_become_variables_and_named_ones_win() {
        let dir = Views::new(&[(
            "todo.html",
            "{{ title }}{% if not done %} (to do){% endif %}",
        )]);
        dir.enter();
        let todo = Todo {
            title: "ship",
            done: false,
        };
        assert_eq!(render!("todo.html", ..todo).unwrap().0, "ship (to do)");
        let todo = Todo {
            title: "ship",
            done: false,
        };
        let page = render!("todo.html", title => "release", ..todo);
        assert_eq!(page.unwrap().0, "release (to do)");
    }

    #[test]
    fn a_template_needs_no_variables_and_a_trailing_comma_is_fine() {
        let dir = Views::new(&[("about.html", "about"), ("hi.html", "hi {{ name }}")]);
        dir.enter();
        assert_eq!(render!("about.html").unwrap().0, "about");
        let name = "ann";
        assert_eq!(render!("hi.html", name,).unwrap().0, "hi ann");
    }

    #[test]
    fn html_templates_escape_values_and_others_dont() {
        let dir = Views::new(&[("page.html", "{{ v }}"), ("mail.txt", "{{ v }}")]);
        dir.enter();
        let v = "<b>hi</b>";
        assert_eq!(
            render!("page.html", v).unwrap().0,
            "&lt;b&gt;hi&lt;&#x2f;b&gt;"
        );
        assert_eq!(render!("mail.txt", v).unwrap().0, v);
    }

    #[test]
    fn a_render_error_is_a_500_that_hides_the_details() {
        let dir = Views::new(&[(
            "page.html",
            "<p>secret markup</p>{{ undefined_function() }}",
        )]);
        async fn page(_: Request) -> Result<Html> {
            Ok(render!("page.html")?)
        }
        async fn missing(_: Request) -> Result<Html> {
            Ok(render!("nowhere.html")?)
        }
        let router = Router::new()
            .at("/page", get(page))
            .at("/missing", get(missing));
        let states = States::new().add(View::new(&dir.0));
        let client = TestClient::new((router, states));

        block_on(async {
            for uri in ["/page", "/missing"] {
                let resp = client.request(Method::GET, uri).await;
                assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
                assert_eq!(text(resp).await, "Failed to render the page");
            }
        });
    }

    #[test]
    fn the_error_names_the_template() {
        let dir = Views::new(&[("page.html", "line one\n{{ undefined_function() }}")]);
        dir.enter();
        let message = render!("page.html").unwrap_err().to_string();
        assert!(message.contains("page.html"), "{message}");
        assert!(message.contains(":2"), "{message}");
    }

    #[test]
    fn a_worker_without_a_view_fails_when_it_renders() {
        async fn page(_: Request) -> Result<Html> {
            Ok(render!("page.html")?)
        }
        let client = TestClient::new(Router::new().at("/", get(page)));
        block_on(async {
            let resp = client.request(Method::GET, "/").await;
            assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        });

        enter(None);
        let message = render!("page.html").unwrap_err().to_string();
        assert!(
            message.contains("There is no `View` on this thread"),
            "{message}"
        );
    }

    #[test]
    fn clients_on_one_thread_each_render_with_their_own_view() {
        let english = Views::new(&[("hi.html", "hello")]);
        let french = Views::new(&[("hi.html", "bonjour")]);
        async fn hi(_: Request) -> Result<Html> {
            Ok(render!("hi.html")?)
        }
        let client = |dir: &Views| {
            let states = States::new().add(View::new(&dir.0));
            TestClient::new((Router::new().at("/", get(hi)), states))
        };
        let (en, fr) = (client(&english), client(&french));

        let get = || {
            http::Request::get("/")
                .body(crate::body::Body::empty())
                .unwrap()
        };
        block_on(async {
            // Both requests are sent before either response is awaited.
            let (to_en, to_fr) = (en.send(get()), fr.send(get()));
            assert_eq!(text(to_fr.await).await, "bonjour");
            assert_eq!(text(to_en.await).await, "hello");
        });
    }

    #[test]
    fn a_background_job_renders_too() {
        struct Sent(RefCell<String>);
        let dir = Views::new(&[("mail.txt", "dear {{ name }}")]);
        async fn signup(_: Request, worker: &Worker) -> &'static str {
            worker.spawn(async |sent: &Sent| {
                let name = "ann";
                *sent.0.borrow_mut() = render!("mail.txt", name).unwrap().0;
            });
            "ok"
        }
        let states = States::new()
            .add(View::new(&dir.0))
            .add(Sent(RefCell::default()));
        let client = TestClient::new((Router::new().at("/", post(signup)), states));

        block_on(async {
            client.request(Method::POST, "/").await;
            enter(None);
            client.run_jobs().await;
        });
        assert_eq!(*client.states().expect::<Sent>().0.borrow(), "dear ann");
    }

    #[test]
    fn a_syntax_error_panics_at_startup_naming_the_file_and_line() {
        let dir = Views::new(&[("ok.html", "fine"), ("bad.html", "one\n{% if %}")]);
        let path = dir.0.clone();
        let message = panic_message(move || {
            View::new(&path);
        });
        let bad = dir.0.join("bad.html");
        assert!(message.contains(&format!("{}", bad.display())), "{message}");
        assert!(message.contains(":2"), "{message}");
    }

    #[test]
    fn a_missing_directory_panics_with_its_absolute_path() {
        let message = panic_message(|| {
            View::new("no-such-templates-dir");
        });
        let absolute = std::env::current_dir()
            .unwrap()
            .join("no-such-templates-dir");
        assert!(
            message.contains(&format!("{}", absolute.display())),
            "{message}"
        );
    }

    #[test]
    fn hidden_files_and_folders_are_skipped() {
        let dir = Views::new(&[
            ("page.html", "page"),
            (".DS_Store", "\u{0}{% if"),
            (".git/HEAD", "{% if"),
        ]);
        dir.enter();
        assert_eq!(render!("page.html").unwrap().0, "page");
        assert!(render!(".git/HEAD").is_err());
    }

    #[test]
    fn clones_share_the_templates() {
        let dir = Views::new(&[("page.html", "page")]);
        let view = View::new(&dir.0);
        let clone = view.clone();
        assert!(Arc::ptr_eq(&view.0, &clone.0));
    }
}
