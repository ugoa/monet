//! HTML pages from Jinja templates, with the `view` feature, which is on by default.
//!
//! [`View`] loads every template in a directory, and a handler borrows it as a state to render a
//! page. The templates use the Jinja syntax that [minijinja](https://docs.rs/minijinja)
//! implements, with `{% extends %}`, `{% include %}`, blocks, macros, loops and filters:
//!
//! ```no_run
//! use monet::{Request, Router, Server, States, View, get, render};
//! use monet::{response::Result, types::Html};
//!
//! async fn hello(req: Request, view: &View) -> Result<Html<String>> {
//!     let name = req.uri().query().unwrap_or("world");
//!     Ok(render!(view, "hello.html", name)?)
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
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use minijinja::{Environment, Value, value::Serde};
use serde::Serialize;

use crate::{error::RenderError, types::Html};

/// The templates of an app, loaded from a directory and ready to render.
///
/// Add it to the states, and a handler borrows it as `&View`. Cloning it is cheap, and the clones
/// share the templates, so it can be built once and added to every worker's states.
///
/// A template is named by its path in the directory, with `/` between folders, such as
/// `index.html` or `partials/nav.html`; those are the names that `render`, `{% extends %}` and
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

    /// Renders the template `name` with the fields of `ctx` as its variables. `ctx` is any value
    /// that serializes to a map, such as a struct that derives `Serialize`. For variables that
    /// aren't already in a struct, [`render!`](crate::render) takes them one by one.
    ///
    /// ```no_run
    /// use monet::{Request, View, response::Result, types::Html};
    ///
    /// #[derive(serde::Serialize)]
    /// struct Profile {
    ///     name: String,
    ///     posts: u32,
    /// }
    ///
    /// async fn profile(_req: Request, view: &View) -> Result<Html<String>> {
    ///     let profile = Profile { name: "ann".into(), posts: 3 };
    ///     // The template sees `{{ name }}` and `{{ posts }}`.
    ///     Ok(view.render("profile.html", profile)?)
    /// }
    /// ```
    pub fn render(&self, name: &str, ctx: impl Serialize) -> Result<Html<String>, RenderError> {
        let template = self.0.get_template(name).map_err(RenderError)?;
        let page = template
            .render(Value::from(Serde(ctx)))
            .map_err(RenderError)?;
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

/// The variables that [`render!`](crate::render) collects.
#[doc(hidden)]
#[derive(Default, Serialize)]
#[serde(transparent)]
pub struct Context(BTreeMap<&'static str, Value>);

impl Context {
    pub fn with(mut self, key: &'static str, value: impl Serialize) -> Self {
        self.0.insert(key, Value::from(Serde(value)));
        self
    }
}

/// Renders a template of a [`View`] with the variables that follow its name, and returns
/// `Result<Html<String>, RenderError>`, as [`View::render`] does. A name alone passes the variable
/// of that name, and `name => value` passes any value. Each one can be anything that implements
/// `Serialize`:
///
/// ```no_run
/// use monet::{Request, View, render, response::Result, types::Html};
///
/// #[derive(serde::Serialize)]
/// struct Todo {
///     title: String,
///     done: bool,
/// }
///
/// async fn todos(_req: Request, view: &View) -> Result<Html<String>> {
///     let todos = vec![Todo { title: "write docs".into(), done: false }];
///     Ok(render!(view, "todos.html", todos, title => "My todos")?)
/// }
///
/// async fn about(_req: Request, view: &View) -> Result<Html<String>> {
///     Ok(render!(view, "about.html")?)
/// }
/// ```
#[macro_export]
macro_rules! render {
    ($view:expr, $name:expr $(, $key:ident $(=> $value:expr)?)* $(,)?) => {
        $crate::View::render(
            &$view,
            $name,
            $crate::view::Context::default()
                $(.with(stringify!($key), $crate::__view_value!($key $(=> $value)?)))*,
        )
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __view_value {
    ($key:ident) => {
        $key
    };
    ($key:ident => $value:expr) => {
        $value
    };
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use http::{Method, StatusCode, header};
    use serde::Serialize;

    use super::*;
    use crate::{
        Request, Router, States, block_on, get,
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
    fn a_handler_renders_a_page() {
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
        async fn list(_: Request, view: &View) -> Result<Html<String>> {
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
            Ok(render!(view, "todos/list.html", todos, owner => "ann")?)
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
    fn a_struct_can_be_the_context() {
        let dir = Views::new(&[(
            "todo.html",
            "{{ title }}{% if not done %} (to do){% endif %}",
        )]);
        let view = View::new(&dir.0);
        let page = view.render(
            "todo.html",
            Todo {
                title: "ship",
                done: false,
            },
        );
        assert_eq!(page.unwrap().0, "ship (to do)");
    }

    #[test]
    fn html_templates_escape_values_and_others_dont() {
        let dir = Views::new(&[("page.html", "{{ v }}"), ("mail.txt", "{{ v }}")]);
        let view = View::new(&dir.0);
        let v = "<b>hi</b>";
        assert_eq!(
            render!(view, "page.html", v).unwrap().0,
            "&lt;b&gt;hi&lt;&#x2f;b&gt;"
        );
        assert_eq!(render!(view, "mail.txt", v).unwrap().0, v);
    }

    #[test]
    fn a_render_error_is_a_500_that_hides_the_details() {
        let dir = Views::new(&[(
            "page.html",
            "<p>secret markup</p>{{ undefined_function() }}",
        )]);
        async fn page(_: Request, view: &View) -> Result<Html<String>> {
            Ok(render!(view, "page.html")?)
        }
        async fn missing(_: Request, view: &View) -> Result<Html<String>> {
            Ok(render!(view, "nowhere.html")?)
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
        let err = render!(View::new(&dir.0), "page.html").unwrap_err();
        let message = err.to_string();
        assert!(message.contains("page.html"), "{message}");
        assert!(message.contains(":2"), "{message}");
    }

    #[test]
    fn a_syntax_error_panics_at_startup_naming_the_file_and_line() {
        let dir = Views::new(&[("ok.html", "fine"), ("bad.html", "one\n{% if %}")]);
        let path = dir.0.clone();
        let message = panic_message(move || {
            View::new(&path);
        });
        assert!(
            message.contains(&format!("{}", dir.0.join("bad.html").display())),
            "{message}"
        );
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
        let view = View::new(&dir.0);
        assert_eq!(render!(view, "page.html").unwrap().0, "page");
        assert!(render!(view, ".git/HEAD").is_err());
    }

    #[test]
    fn clones_share_the_templates() {
        let dir = Views::new(&[("page.html", "page")]);
        let view = View::new(&dir.0);
        let clone = view.clone();
        assert!(Arc::ptr_eq(&view.0, &clone.0));
    }
}
