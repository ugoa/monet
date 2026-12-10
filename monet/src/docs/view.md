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

# Content types and escaping

The extension of a template decides the `Content-Type` of the response, and whether values are
escaped, so the same API renders HTML pages, XML feeds and plain text emails. The [`View`] page has
the full list.

To use a rendered template outside of a response, such as for the body of an email,
[`Rendered::into_string`] gives the text:

```rust
use monet::{View, context, error::RenderError};

fn welcome_mail(view: &View, name: &str) -> Result<String, RenderError> {
    Ok(view.render("welcome.txt", context! { name })?.into_string())
}
```
