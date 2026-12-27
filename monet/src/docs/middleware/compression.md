Compresses the responses of the routes it wraps. It needs the `compression` feature.

It picks the best encoding the client lists in `Accept-Encoding`: Zstandard, Brotli, gzip or
deflate, in that order when the client likes them equally, just like [`ServeDir`](crate::ServeDir)
does for precompressed files. Text pages, JSON and scripts often shrink to a fraction of their
size, which makes pages load a lot faster on slow networks:

```rust
#[cfg(feature = "compression")] {
use monet::{Request, Router, middleware::Compression, router::get};

async fn report(_req: Request) -> String {
    "a long report ".repeat(1000)
}

let app = Router::new().at("/report", get(report)).wrap(Compression::new());
}
```

It compresses text, JSON, JavaScript, XML, SVG and WebAssembly, and leaves other types alone,
since images, videos and archives are compressed already. It also skips:

- a [server-sent event](crate::sse) stream, because each open stream would keep an encoder of
  hundreds of KiB in memory for as long as the page stays open;
- a response that is already encoded, such as a precompressed file from
  [`ServeDir`](crate::ServeDir);
- a partial response to a `Range` request;
- a response with `Cache-Control: no-transform`;
- a body known to be smaller than [`min_size`](Compression::min_size), 1024 bytes by default.

Any other streaming body is compressed chunk by chunk, and each chunk goes out as soon as it's
compressed.
