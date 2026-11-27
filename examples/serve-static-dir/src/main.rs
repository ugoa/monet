//! Serves the folders in `public/`: a static site at the root, versioned docs, a single-page app and
//! downloads, next to ordinary routes. `Compression` compresses the files that have no
//! precompressed copy, for clients that accept it.
//!
//! Run it with `cargo run -p serve-static-dir`, then try these in another terminal. It listens on
//! `127.0.0.1:9527`.
//!
//! ```sh
//! curl -i 127.0.0.1:9527/                                 # site/index.html, with Cache-Control from a middleware
//! curl 127.0.0.1:9527/about                               # site/about.html, through `html_as_default_extension`
//! curl -i -H 'accept-encoding: br' 127.0.0.1:9527/style.css # content-encoding: br, from style.css.br
//! curl -s -D - -o /dev/null -H 'accept-encoding: zstd' 127.0.0.1:9527/style.css
//!                                                         # no style.css.zst, so compressed on the fly
//! curl -s -D - -o /dev/null -H 'accept-encoding: gzip' 127.0.0.1:9527/
//!                                                         # index.html compressed on the fly, with a weak ETag
//! curl -I 127.0.0.1:9527/style.css                        # HEAD: the headers and an ETag, no body
//! curl -i -H 'if-none-match: "<etag>"' 127.0.0.1:9527/style.css # 304, with the ETag from the HEAD
//! curl -i -X POST 127.0.0.1:9527/style.css                # 405, with Allow: GET, HEAD
//!
//! curl -i 127.0.0.1:9527/docs/v1                          # 307 to /docs/v1/
//! curl 127.0.0.1:9527/docs/v1/                            # docs/index.html
//! curl 127.0.0.1:9527/docs/v2/guide.html
//! curl 127.0.0.1:9527/docs/v2/missing.html                # 404 from the fallback, which reads {version}
//!
//! curl -i 127.0.0.1:9527/app                              # 307 to /app/
//! curl 127.0.0.1:9527/app/settings/profile                # spa/index.html, from the ServeFile fallback
//! curl 127.0.0.1:9527/app/app.js
//!
//! curl -i -H 'range: bytes=0-15' 127.0.0.1:9527/downloads/notes.txt # 206, the first 16 bytes
//! curl 127.0.0.1:9527/downloads/                          # 404 from the fallback: no index for directories
//!
//! curl 127.0.0.1:9527/api/health                          # an ordinary route next to the root mount
//! curl 127.0.0.1:9527/robots.txt                          # a single file, from ServeFile
//! curl -i 127.0.0.1:9527/%2e%2e/Cargo.toml                # 404: paths can't leave the folder
//! ```

use http::{HeaderValue, StatusCode, header};
use monet::{
    Compression, Next, Path, Request, Response, Router, ServeDir, ServeFile, get, response::Result,
};
use serde::Deserialize;

const PUBLIC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/public");

fn public(path: &str) -> String {
    format!("{PUBLIC}/{path}")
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

#[derive(Deserialize)]
struct Version {
    version: String,
}

// A ServeDir fallback is an ordinary handler, so it can read path parameters and states.
async fn missing_doc(req: Request) -> Result<(StatusCode, String)> {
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

        let docs =
            Router::new().serve_dir("/", ServeDir::new(public("docs")).fallback(missing_doc));

        let site = Router::new()
            .serve_dir(
                "/",
                ServeDir::new(public("site"))
                    .html_as_default_extension(true)
                    .precompressed_br()
                    .precompressed_gzip(),
            )
            .wrap(cache_for_an_hour);

        Router::new()
            .at("/api/health", get(health))
            // ServeFile serves one file, and works like any other handler.
            .at("/robots.txt", get(ServeFile::new(public("robots.txt"))))
            .serve_dir("/app", app)
            .serve_dir("/downloads", downloads)
            .nest("/docs/{version}", docs)
            .merge(site)
            // Leaves alone a response that is already encoded, such as `style.css.br`. The files
            // here are tiny, so the threshold is lowered from its default of 1 KiB to show it.
            .wrap(Compression::new().min_size(128))
    })
    .bind("127.0.0.1:9527")
    .run();
}
