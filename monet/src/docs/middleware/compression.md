Compresses the responses of the routes it wraps. It needs the `compression` feature.

It picks the best encoding that the client lists in `Accept-Encoding`: Brotli, Zstandard, gzip or
deflate, in that order when the client likes them equally. Text pages, JSON and scripts often
shrink to a fraction of their size, which makes pages load faster on slow networks:

```rust
use monet::{Compression, Request, Router, router::get};

async fn report(_req: Request) -> String {
    "a long report ".repeat(1000)
}

let app = Router::new().at("/report", get(report)).wrap(Compression::new());
```

# What gets compressed

It compresses text, JSON, JavaScript, XML, SVG and WebAssembly, and leaves other types alone,
because images, videos and archives are compressed already. It also skips:

- a response that is already encoded, such as a precompressed file from
  [`ServeDir`](crate::ServeDir);
- a partial response to a `Range` request;
- a response with `Cache-Control: no-transform`;
- a body known to be smaller than [`min_size`](Self::min_size), 1024 bytes by default.

A streaming body, such as a [server-sent event](crate::sse) stream, is compressed chunk by chunk,
and each chunk is sent as soon as it is compressed.
