use std::{
    convert::Infallible,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use monet::{
    Body, Control, Html, Request, Response, Router, Sse, router::get, rt::time::sleep, sse::Event,
    stream,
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

/// A browser that reconnects sends the last event ID it saw in `Last-Event-ID`.
async fn clock(req: Request, control: &Control) -> Sse {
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
    Sse::new(ticks, control.shutdown_triggered()).keep_alive(Duration::from_secs(5))
}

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
    .bind("127.0.0.1:9527")
    .run();
}
