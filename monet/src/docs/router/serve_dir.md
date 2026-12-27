Serves the files of a directory under `prefix`, which is just right for CSS, scripts and images.

In the example below, `/static/css/site.css` gets the file `css/site.css` from
`assets`, with a `Content-Type` that matches its extension, and a directory gets its `index.html`:

```rust
use monet::{Request, Router, ServeDir, router::get};
# async fn home(_req: Request) {}

let app = Router::new()
    .at("/", get(home))
    .serve_dir("/static", ServeDir::new("assets"));
```

[`ServeDir`](crate::ServeDir) answers conditional and `Range` requests, so browsers can cache files
and resume downloads. It can also send precompressed copies, such as `site.css.br`, to clients that
accept them. Its options cover index files, trailing slashes and a fallback handler for missing
files.

A relative directory is relative to wherever the process runs. To find files next to the crate's
sources, build the path with `concat!(env!("CARGO_MANIFEST_DIR"), "/assets")`. `serve_dir` panics
if the prefix doesn't start with `/`.
