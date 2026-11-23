//! Serves the folders in `public/`: a static site at the root, versioned docs, a single-page app and
//! downloads, next to ordinary routes.
//!
//! Run it with `cargo run -p serve-static-dir`, then try these in another terminal. It listens on
//! `0.0.0.0:9527`.
//!
//! ```sh
//! curl -i 0.0.0.0:9527/                                   # site/index.html, with Cache-Control from a middleware
//! curl 0.0.0.0:9527/about                                 # site/about.html, through `html_as_default_extension`
//! curl -i -H 'accept-encoding: br' 0.0.0.0:9527/style.css # content-encoding: br, from style.css.br
//! curl -I 0.0.0.0:9527/style.css                          # HEAD: the headers and an ETag, no body
//! curl -i -H 'if-none-match: "<etag>"' 0.0.0.0:9527/style.css   # 304, with the ETag from the HEAD
//! curl -i -X POST 0.0.0.0:9527/style.css                  # 405, with Allow: GET, HEAD
//!
//! curl -i 0.0.0.0:9527/docs/v1                            # 307 to /docs/v1/
//! curl 0.0.0.0:9527/docs/v1/                              # docs/index.html
//! curl 0.0.0.0:9527/docs/v2/guide.html
//! curl 0.0.0.0:9527/docs/v2/missing.html                  # 404 from the fallback, which reads {version}
//!
//! curl -i 0.0.0.0:9527/app                                # 307 to /app/
//! curl 0.0.0.0:9527/app/settings/profile                  # spa/index.html, from the ServeFile fallback
//! curl 0.0.0.0:9527/app/app.js
//!
//! curl -i -H 'range: bytes=0-15' 0.0.0.0:9527/downloads/notes.txt   # 206, the first 16 bytes
//! curl 0.0.0.0:9527/downloads/                            # 404 from the fallback: no index for directories
//!
//! curl 0.0.0.0:9527/api/health                            # an ordinary route next to the root mount
//! curl 0.0.0.0:9527/robots.txt                            # a single file, from ServeFile
//! curl -i 0.0.0.0:9527/%2e%2e/Cargo.toml                  # 404: paths can't leave the folder
//! ```

use http::{HeaderValue, StatusCode, header};
use monet::{Error, Next, Path, Request, Response, Router, ServeDir, ServeFile, get};
use serde::Deserialize;

const PUBLIC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/public");

fn public(path: &str) -> String {
    format!("{PUBLIC}/{path}")
}

// A static site at the root. `/about` serves `about.html`, and `style.css` is also served from
// `style.css.br` or `style.css.gz` when the client accepts that encoding.
fn site() -> Router {
    let site = ServeDir::new(public("site"))
        .html_as_default_extension(true)
        .precompressed_br()
        .precompressed_gzip();

    // `wrap` applies to the routes added so far, so only the site's files get the header.
    Router::new().serve_dir("/", site).wrap(cache_for_an_hour)
}

// A 304 must carry the same caching headers as the 200 it stands for.
async fn cache_for_an_hour(req: Request, next: Next<'_>) -> Response {
    let mut resp = next.run(req).await;
    if resp.status().is_success() || resp.status() == StatusCode::NOT_MODIFIED {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=3600"),
        );
    }
    resp
}

// The same folder serves every version of the docs. It is mounted at the root of a router that is
// nested under a prefix with a parameter.
fn docs() -> Router {
    Router::new().serve_dir("/", ServeDir::new(public("docs")).fallback(missing_doc))
}

#[derive(Deserialize)]
struct Version {
    version: String,
}

// A ServeDir fallback is an ordinary handler, so it can read path parameters and states.
async fn missing_doc(req: Request) -> Result<(StatusCode, String), Error> {
    let Path(Version { version }) = req.path()?;
    let msg = format!("{} is not part of the {version} docs", req.uri().path());
    Ok((StatusCode::NOT_FOUND, msg))
}

async fn missing_download(req: Request) -> (StatusCode, String) {
    let msg = format!("no download at {}", req.uri().path());
    (StatusCode::NOT_FOUND, msg)
}

async fn health(_req: Request) -> &'static str {
    "ok"
}

fn main() {
    monet::Server::new(|| {
        // A single-page app: every path that isn't a file gets `index.html`, and the app's own
        // code reads the path.
        let app = ServeDir::new(public("spa")).fallback(ServeFile::new(public("spa/index.html")));

        // Downloads don't serve `index.html` for directories, so `/downloads/` gets the fallback.
        let downloads = ServeDir::new(public("downloads"))
            .append_index_html_on_directories(false)
            .fallback(missing_download);

        Router::new()
            .at("/api/health", get(health))
            // ServeFile serves one file, and works like any other handler.
            .at("/robots.txt", get(ServeFile::new(public("robots.txt"))))
            .serve_dir("/app", app)
            .serve_dir("/downloads", downloads)
            .nest("/docs/{version}", docs())
            .merge(site())
    })
    .bind("0.0.0.0:9527")
    .run();
}
