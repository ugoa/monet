Renders HTML pages and other text from Jinja templates. It needs the `view` feature.

Templates use the Jinja syntax that [minijinja](https://docs.rs/minijinja) implements, with
`{% extends %}`, `{% include %}`, blocks, macros, loops and filters. A [`View`] loads every template
in a directory once, at startup, and goes into each worker's state. A handler then takes it as
`&View`, like any other state, and renders a template with the variables that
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

[`View::render`] returns a [`Page`], a `Result` that a handler can return as it is. If a template
fails to render, say because it calls a function that doesn't exist, the client gets a `500`, and
the error is logged with the template's name and line.

# Loading templates and variables

[`View`] covers loading the templates of a directory, and how templates are named.
[`context!`](crate::context) covers the variables a template gets.

# Content types and escaping

A template's name also decides the response's `Content-Type` and whether values get escaped, so
the same API renders HTML pages, XML feeds and plain-text emails. The last extension with a known
type counts, so `home.html.j2` works the same as `home.html`, and a name without one is treated as
HTML:

| Name                                  | Content type                  | Values      |
|---------------------------------------|-------------------------------|-------------|
| `login.html`, `login.j2`, `login`     | `text/html`                   | escaped     |
| `sitemap.xml`, `feed.rss`, `logo.svg` | the XML type of the extension | escaped     |
| `robots.txt`, `users.csv`             | the type of the extension     | as they are |

Escaping makes text from users safe to show in a page. The `safe` filter marks a value that's
already HTML, and an included template is escaped according to its own name.

# Rendering outside a response

To use a rendered template somewhere else, such as the body of an email,
[`Rendered::into_string`] gives back the text:

```rust
use monet::{View, context, error::RenderError};

fn welcome_mail(view: &View, name: &str) -> Result<String, RenderError> {
    Ok(view.render("welcome.txt", context! { name })?.into_string())
}
```
