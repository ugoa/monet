//! Responses that stream: server-sent events with `Sse`, and a plain body with
//! `Body::from_stream`.
//!
//! Run it with `cargo run -p server-sent-events`, or on compio with
//! `cargo run -p server-sent-events --features compio`, then open http://localhost:9527 in a
//! browser. It listens on `0.0.0.0:9527`. From a terminal:
//!
//! ```sh
//! curl -N 0.0.0.0:9527/clock   # an event every second, and a comment after 5s of silence
//! curl -N 0.0.0.0:9527/lines   # five lines, one every half second
//! ```
//!
//! The clock never ends on its own, but it ends when the server starts a graceful stop, so Ctrl-C
//! doesn't wait for open pages. The browser then reconnects, and continues from the last event ID
//! that it saw once the server is back.

use std::{
    convert::Infallible,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures_util::{Stream, stream};
use monet::{
    Request, Response, Router,
    body::Body,
    get,
    rt::time::sleep,
    sse::{Event, Sse},
    types::Html,
};

const PAGE: &str = r#"<!doctype html>
<title>Server-sent events</title>
<p>Seconds since 1970: <b id="clock">waiting</b></p>
<script>
  const events = new EventSource("/clock");
  events.addEventListener("tick", (e) => {
    document.getElementById("clock").textContent = e.data;
  });
</script>
"#;

async fn page(_req: Request) -> Html<&'static str> {
    Html(PAGE)
}

/// A `tick` event every second, with the second as its ID. A browser that reconnects sends the
/// last ID it saw in `Last-Event-ID`.
async fn clock(req: Request) -> Sse<impl Stream<Item = Event>> {
    let resumed = req
        .headers()
        .get("last-event-id")
        .and_then(|id| id.to_str().ok()?.parse::<u64>().ok());
    if let Some(id) = resumed {
        println!("a client resumed the clock after second {id}");
    }
    let ticks = stream::unfold((), async |()| {
        sleep(Duration::from_secs(1)).await;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let tick = Event::new()
            .event("tick")
            .id(now.to_string())
            .data(now.to_string());
        Some((tick, ()))
    });
    Sse::new(ticks).keep_alive(Duration::from_secs(5))
}

/// Five lines of text, each sent as soon as it is ready.
async fn lines(_req: Request) -> Response {
    let lines = stream::unfold(1, async |n| {
        if n > 5 {
            return None;
        }
        sleep(Duration::from_millis(500)).await;
        Some((Ok::<_, Infallible>(format!("line {n} of 5\n")), n + 1))
    });
    Response::new(Body::from_stream(lines))
}

fn main() {
    tracing_subscriber::fmt().init();

    monet::Server::new(|| {
        Router::new()
            .at("/", get(page))
            .at("/clock", get(clock))
            .at("/lines", get(lines))
    })
    .bind("0.0.0.0:9527")
    .run();
}
