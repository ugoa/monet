The templates of an app, loaded from a directory and ready to render.

Build it once with [`View::new`], add it to the state in the app factory, and render with
[`render`](Self::render). Cloning a `View` is cheap, and every clone shares the same templates, so
all workers can use one copy:

```rust,no_run
use monet::{Router, Server, State, View};

let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));
Server::new(move || (Router::new(), State::new().add(view.clone())))
    .bind("127.0.0.1:3000")
    .run();
```

# Template names

A template is named by its path inside the directory, with `/` between folders, such as
`index.html` or `partials/nav.html`. Those are the names that `render`, `{% extends %}` and
`{% include %}` take.

# Content types and escaping

The name also decides the content type of the response, and whether values are escaped. The last
extension with a known type counts, so `home.html.j2` works the same as `home.html`, and a name
without one is treated as HTML:

| Name                                  | Content type                  | Values      |
|---------------------------------------|-------------------------------|-------------|
| `login.html`, `login.j2`, `login`     | `text/html`                   | escaped     |
| `sitemap.xml`, `feed.rss`, `logo.svg` | the XML type of the extension | escaped     |
| `robots.txt`, `users.csv`             | the type of the extension     | as they are |

Escaping makes text from users safe to show in a page. The `safe` filter marks a value that is
already HTML, and an included template is escaped according to its own name.
