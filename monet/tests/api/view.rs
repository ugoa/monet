use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

use http::{StatusCode, header};
use serde::Serialize;
use monet::{
    Context, IntoResponse, Page, Rendered, Request, Router, State, View, Worker, block_on, context,
    response::Result,
    router::{get, post},
    test_util::{TestClient, text},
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

    fn render(&self, name: &str, vars: Context) -> Page {
        View::new(&self.0).render(name, vars)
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
    async fn list(_: Request, view: &View) -> Page {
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
        view.render("todos/list.html", context! { todos, owner: "ann" })
    }
    let state = State::new().add(View::new(&dir.0));
    let client = TestClient::new((Router::new().at("/", get(list)), state));

    block_on(async {
        let resp = client.get("/").await;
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
fn the_fields_of_a_struct_or_the_entries_of_a_map_become_variables() {
    let dir = Views::new(&[(
        "todo.html",
        "{{ title }}{% if not done %} (to do){% endif %}",
    )]);
    let todo = Todo {
        title: "ship",
        done: false,
    };
    let page = dir.render("todo.html", context! { ..todo });
    assert_eq!(page.unwrap().into_string(), "ship (to do)");
    let page = dir.render(
        "todo.html",
        context! { ..BTreeMap::from([("title", "release")]) },
    );
    assert_eq!(page.unwrap().into_string(), "release (to do)");
}

#[test]
fn context_collects_names_values_and_fields_and_named_ones_win() {
    let dir = Views::new(&[(
        "todo.html",
        "{{ owner }}: {{ title }}{% if not done %} (to do){% endif %}",
    )]);
    let todo = Todo {
        title: "ship",
        done: false,
    };
    let owner = "ann";
    let page = dir.render("todo.html", context! { owner, ..todo });
    assert_eq!(page.unwrap().into_string(), "ann: ship (to do)");
    // The macro borrows `owner` and `todo`, so they can still be used.
    let vars = context! { ..todo, title: String::from("release"), owner: "bob", };
    let page = dir.render("todo.html", vars);
    assert_eq!(page.unwrap().into_string(), "bob: release (to do)");
}

#[test]
fn a_template_needs_no_variables() {
    let dir = Views::new(&[("about.html", "about")]);
    let page = dir.render("about.html", context! {});
    assert_eq!(page.unwrap().into_string(), "about");
}

#[test]
fn the_name_decides_the_content_type_and_the_escaping() {
    const HTML: &str = "text/html; charset=utf-8";
    const PLAIN: &str = "text/plain; charset=utf-8";
    let cases = [
        ("page.html", HTML, true),
        ("PAGE2.HTML", HTML, true),
        ("home.html.j2", HTML, true),
        ("login.j2", HTML, true),
        ("users.jinja2", HTML, true),
        ("admin.jinja", HTML, true),
        ("about.html.tera", HTML, true),
        ("page.unknown", HTML, true),
        ("user.card.tmpl", HTML, true),
        ("v1.2/plain", HTML, true),
        ("sitemap.xml", "text/xml; charset=utf-8", true),
        ("feed.rss.j2", "application/rss+xml", true),
        ("logo.svg", "image/svg+xml", true),
        ("page.xhtml", "application/xhtml+xml", true),
        ("mail.txt", PLAIN, false),
        ("mail2.txt.j2", PLAIN, false),
        ("mail3.txt.tmpl", PLAIN, false),
        ("users.csv", "text/csv; charset=utf-8", false),
        ("data.json", "application/json", false),
    ];
    let dir = Views::new(&cases.map(|(name, ..)| (name, "{{ v }}")));
    async fn page(req: Request, view: &View) -> Page {
        view.render(&req.uri().path()[1..], context! { v: "<b>" })
    }
    let state = State::new().add(View::new(&dir.0));
    let client = TestClient::new((Router::new().at("/{*name}", get(page)), state));

    block_on(async {
        for (name, content_type, escaped) in cases {
            let resp = client.get(&format!("/{name}")).await;
            assert_eq!(resp.headers()[header::CONTENT_TYPE], content_type, "{name}");
            let expected = if escaped { "&lt;b&gt;" } else { "<b>" };
            assert_eq!(text(resp).await, expected, "{name}");
        }
    });
}

#[test]
fn an_included_template_is_escaped_by_its_own_name() {
    let dir = Views::new(&[
        (
            "page.html",
            "{% include 'nav.j2' %} {% include 'note.txt' %} {{ v }}",
        ),
        ("nav.j2", "{{ v }}"),
        ("note.txt", "{{ v }}"),
    ]);
    let page = dir.render("page.html", context! { v: "<b>" });
    assert_eq!(page.unwrap().into_string(), "&lt;b&gt; <b> &lt;b&gt;");
}

#[test]
fn a_header_in_front_replaces_the_content_type() {
    let dir = Views::new(&[("feed.xml", "<feed/>")]);
    async fn feed(_: Request, view: &View) -> Result<impl IntoResponse + use<>> {
        let feed = view.render("feed.xml", context! {})?;
        Ok(([(header::CONTENT_TYPE, "application/atom+xml")], feed))
    }
    let state = State::new().add(View::new(&dir.0));
    let client = TestClient::new((Router::new().at("/", get(feed)), state));
    let resp = block_on(client.get("/"));
    let types: Vec<_> = resp
        .headers()
        .get_all(header::CONTENT_TYPE)
        .iter()
        .collect();
    assert_eq!(types, ["application/atom+xml"]);
}

#[test]
fn a_render_error_is_a_500_that_hides_the_details() {
    let dir = Views::new(&[(
        "page.html",
        "<p>secret markup</p>{{ undefined_function() }}",
    )]);
    async fn page(_: Request, view: &View) -> Page {
        view.render("page.html", context! {})
    }
    async fn missing(_: Request, view: &View) -> Result<Rendered> {
        Ok(view.render("nowhere.html", context! {})?)
    }
    let router = Router::new()
        .at("/page", get(page))
        .at("/missing", get(missing));
    let state = State::new().add(View::new(&dir.0));
    let client = TestClient::new((router, state));

    block_on(async {
        for uri in ["/page", "/missing"] {
            let resp = client.get(uri).await;
            assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(text(resp).await, "Failed to render the page");
        }
    });
}

#[test]
fn the_error_names_the_template() {
    let dir = Views::new(&[("page.html", "line one\n{{ undefined_function() }}")]);
    let page = dir.render("page.html", context! {});
    let message = page.unwrap_err().to_string();
    assert!(message.contains("page.html"), "{message}");
    assert!(message.contains(":2"), "{message}");
}

#[test]
#[should_panic(expected = "needs the state `monet::view::View`")]
fn a_handler_that_takes_a_view_needs_one_in_the_state() {
    async fn page(_: Request, view: &View) -> Page {
        view.render("page.html", context! {})
    }
    TestClient::new(Router::new().at("/", get(page)));
}

#[test]
fn a_background_task_renders_too() {
    struct Sent(RefCell<String>);
    let dir = Views::new(&[("mail.txt", "dear {{ name }}")]);
    async fn signup(_: Request, worker: &Worker) -> &'static str {
        worker.spawn(async |sent: &Sent, view: &View| {
            let page = view.render("mail.txt", context! { name: "ann" });
            *sent.0.borrow_mut() = page.unwrap().into_string();
        });
        "ok"
    }
    let state = State::new()
        .add(View::new(&dir.0))
        .add(Sent(RefCell::default()));
    let client = TestClient::new((Router::new().at("/", post(signup)), state));

    block_on(async {
        client.post("/").await;
        client.run_tasks().await;
    });
    assert_eq!(*client.state().expect::<Sent>().0.borrow(), "dear ann");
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
    assert_eq!(
        dir.render("page.html", context! {}).unwrap().into_string(),
        "page"
    );
    assert!(dir.render(".git/HEAD", context! {}).is_err());
}

#[cfg(unix)]
#[test]
fn links_are_followed_except_hidden_ones() {
    use std::os::unix::fs::symlink;

    let shared = Views::new(&[("nav.html", "nav")]);
    let dir = Views::new(&[("page.html", "{% include 'shared/nav.html' %}")]);
    symlink(&shared.0, dir.0.join("shared")).unwrap();
    // Emacs marks a file that is being edited with a link like this one, which leads nowhere.
    symlink("user@host.1234", dir.0.join(".#page.html")).unwrap();
    let page = dir.render("page.html", context! {});
    assert_eq!(page.unwrap().into_string(), "nav");

    symlink("nowhere.html", dir.0.join("broken.html")).unwrap();
    let path = dir.0.clone();
    let message = panic_message(move || {
        View::new(&path);
    });
    assert!(message.contains("broken.html"), "{message}");
    assert!(message.contains("No such file"), "{message}");
}

#[test]
fn the_directory_itself_can_be_hidden() {
    let dir = Views::new(&[(".templates/page.html", "page")]);
    let view = View::new(dir.0.join(".templates"));
    let page = view.render("page.html", context! {});
    assert_eq!(page.unwrap().into_string(), "page");
}

#[test]
fn a_file_in_place_of_the_directory_panics() {
    let dir = Views::new(&[("page.html", "page")]);
    let path = dir.0.join("page.html");
    let message = panic_message({
        let path = path.clone();
        move || {
            View::new(&path);
        }
    });
    assert!(message.contains(&path.display().to_string()), "{message}");
}
