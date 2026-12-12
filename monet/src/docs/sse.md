Server-sent events: a response that keeps the connection open and sends the client a new event
whenever there is one.

Server-sent events suit live updates that flow in one direction, such as notifications, progress
bars or a feed. In the browser, an `EventSource` reads them and reconnects on its own when the
connection drops:

```js
const source = new EventSource("/countdown");
source.addEventListener("tick", (e) => console.log(e.data));
```

On the server, a handler returns [`Sse`](crate::Sse) with a stream of [`Event`]s:

```rust
use std::time::Duration;

use monet::{Request, Sse, rt::time::sleep, sse::Event, stream};

async fn countdown(_req: Request) -> Sse {
    let events = stream::unfold(3, async |n| {
        sleep(Duration::from_secs(1)).await;
        (n > 0).then(|| (Event::new().event("tick").data(n.to_string()), n - 1))
    });
    Sse::new(events).keep_alive(Duration::from_secs(15))
}
```

The response ends when the stream ends. [`Sse::keep_alive`](crate::Sse::keep_alive) sends a comment
whenever the stream has been quiet for that long, so that proxies keep an idle connection open.

# Events

An [`Event`] carries text in [`data`](Event::data), or JSON in [`json_data`](Event::json_data). It
can also have a name, which picks the listener in the browser, an [`id`](Event::id) that the
browser sends back in `Last-Event-ID` when it reconnects, and a [`retry`](Event::retry) delay for
that reconnect:

```rust
use monet::sse::Event;

#[derive(serde::Serialize)]
struct Progress {
    done: u32,
    total: u32,
}

let event = Event::new()
    .event("progress")
    .id("42")
    .json_data(&Progress { done: 3, total: 10 })
    .unwrap();
```

# Shutdown

An event stream ends when the server starts a graceful stop, so that open pages don't hold up the
stop until its timeout. Browsers then reconnect, either to this server once it is back or to
another one behind the same address.
