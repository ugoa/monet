Collects the variables of a template, for [`View::render`](crate::View::render). It takes them in
the same shape as a Rust struct literal:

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

A value can be anything that implements `serde::Serialize`, which covers strings, numbers, `Vec`s,
`Option`s, maps and the app's own structs with `#[derive(Serialize)]`. The macro only borrows the
values, so the handler can still use them afterwards. A template without variables takes
`context! {}`.
