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

// A ServeDir fallback is an ordinary handler, so it can read path parameters and the state.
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
    tracing_subscriber::fmt().init();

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
