The templates of a directory, loaded once and shared by every clone.

[`View::new`] loads the templates of a directory. Build the `View` once, before the server starts,
and add it to the state in the app factory. Cloning a `View` is cheap and every clone shares the
same templates, so all workers can use one copy:

```rust,no_run
use monet::{Router, Server, State, View};

let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));
Server::new(move || (Router::new(), State::new().add(view.clone())))
    .bind("127.0.0.1:3000")
    .run();
```

# Template names

A template's name is its path inside the directory, with `/` between folders, such as
`index.html` or `partials/nav.html`. Those are the names `render`, `{% extends %}` and
`{% include %}` take.
