use monet::http::StatusCode;
use monet::{
    Path, Request, Router, ServeDir, ServeFile, middleware::Compression, response::Result,
    router::get,
};
use serde::Deserialize;

const PUBLIC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/public");

fn public(path: &str) -> String {
    format!("{PUBLIC}/{path}")
}

#[derive(Deserialize)]
struct Version {
    version: String,
}

/// A `ServeDir` fallback is an ordinary handler, so it can read path parameters.
async fn missing_doc(req: Request) -> Result<(StatusCode, String)> {
    let Path(Version { version }) = req.path()?;
    let msg = format!("{} is not part of the {version} docs\n", req.uri().path());
    Ok((StatusCode::NOT_FOUND, msg))
}

async fn health(_req: Request) -> &'static str {
    "ok\n"
}

fn main() {
    tracing_subscriber::fmt().init();

    monet::Server::new(|| {
        let site = ServeDir::new(public("site"))
            .html_as_default_extension(true)
            .precompressed_br()
            .precompressed_gzip();
        let app = ServeDir::new(public("spa")).fallback(ServeFile::new(public("spa/index.html")));
        let downloads = ServeDir::new(public("downloads")).append_index_html_on_directories(false);
        let docs =
            Router::new().serve_dir("/", ServeDir::new(public("docs")).fallback(missing_doc));

        Router::new()
            .at("/api/health", get(health))
            .at("/robots.txt", get(ServeFile::new(public("robots.txt"))))
            .serve_dir("/app", app)
            .serve_dir("/downloads", downloads)
            .nest("/docs/{version}", docs)
            .serve_dir("/", site)
            // The files here are tiny, so the threshold is lowered from 1 KiB.
            .wrap(Compression::new().min_size(128))
    })
    .bind("127.0.0.1:9527")
    .run();
}
