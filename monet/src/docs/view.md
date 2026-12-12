Renders HTML pages and other text from Jinja templates. It needs the `view` feature.

The templates use the Jinja syntax that [minijinja](https://docs.rs/minijinja) implements, with
`{% extends %}`, `{% include %}`, blocks, macros, loops and filters. A [`View`] loads every template
of a directory once, at startup, and the app adds it to the state of each worker. A handler then
takes it as `&View`, like any other state, and renders a template with the variables that
[`context!`](crate::context) collects:

```rust,no_run
use monet::{Page, Request, Router, Server, State, View, context, router::get};

async fn hello(req: Request, view: &View) -> Page {
    let name = req.uri().query().unwrap_or("world");
    view.render("hello.html", context! { name })
}

let view = View::new("templates");
Server::new(move || {
    let router = Router::new().at("/", get(hello));
    (router, State::new().add(view.clone()))
})
.bind("127.0.0.1:3000")
.run();
```

With `templates/hello.html` as:

```jinja
{% extends "base.html" %}
{% block content %}<h1>Hello, {{ name }}!</h1>{% endblock %}
```

[`View::render`] returns a [`Page`], which is a `Result` that a handler can return as it is. A
template that fails to render, for example because it calls a function that doesn't exist, becomes
a `500` response, and the error is logged with the template's name and line.

# Loading templates

[`View::new`] loads the templates of a directory. Build the `View` once, before the server starts,
and add it to the state in the app factory. Cloning a `View` is cheap, and every clone shares the
same templates, so all workers can use one copy:

```rust,no_run
use monet::{Router, Server, State, View};

let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));
Server::new(move || (Router::new(), State::new().add(view.clone())))
    .bind("127.0.0.1:3000")
    .run();
```

## Template names

A template is named by its path inside the directory, with `/` between folders, such as
`index.html` or `partials/nav.html`. Those are the names that `render`, `{% extends %}` and
`{% include %}` take.

# Variables

The [`context!`](crate::context) macro collects the variables of a template. It takes a list of
variables, in the same shape as a Rust struct literal:

- a name alone, such as `todos`, passes the variable of that name;
- `name: value` passes any value under that name;
- `..value` passes each field of a struct, or each entry of a map, as its own variable. A named
  variable wins over a field of the same name, as in Rust's struct update syntax.

```rust
use monet::{Page, Request, View, context};

#[derive(serde::Serialize)]
struct Profile {
    name: String,
    posts: u32,
}

async fn profile(_req: Request, view: &View) -> Page {
    let profile = Profile { name: "ann".into(), posts: 3 };
    let tags = vec!["rust", "web"];
    // The template sees `{{ name }}`, `{{ posts }}`, `{{ tags }}` and `{{ title }}`.
    view.render("profile.html", context! { tags, title: "Profile", ..profile })
}
```

Each value can be anything that implements `serde::Serialize`, which covers strings, numbers,
`Vec`s, `Option`s, maps and your own structs with `#[derive(Serialize)]`. The macro borrows the
values, so the handler can still use them afterwards. A template without variables takes
`context! {}`.

# Content types and escaping

The name of a template also decides the `Content-Type` of the response, and whether values are
escaped, so the same API renders HTML pages, XML feeds and plain text emails. The last extension
with a known type counts, so `home.html.j2` works the same as `home.html`, and a name without one
is treated as HTML:

| Name                                  | Content type                  | Values      |
|---------------------------------------|-------------------------------|-------------|
| `login.html`, `login.j2`, `login`     | `text/html`                   | escaped     |
| `sitemap.xml`, `feed.rss`, `logo.svg` | the XML type of the extension | escaped     |
| `robots.txt`, `users.csv`             | the type of the extension     | as they are |

Escaping makes text from users safe to show in a page. The `safe` filter marks a value that is
already HTML, and an included template is escaped according to its own name.

# Rendering outside a response

To use a rendered template elsewhere, such as for the body of an email,
[`Rendered::into_string`] gives the text:

```rust
use monet::{View, context, error::RenderError};

fn welcome_mail(view: &View, name: &str) -> Result<String, RenderError> {
    Ok(view.render("welcome.txt", context! { name })?.into_string())
}
```
