Server-sent events: a response that keeps the connection open and sends the client a new event
whenever there is one.

Server-sent events are a good fit for live updates that only flow one way, such as notifications,
progress bars or a feed. In the browser, an `EventSource` reads them, and reconnects on its own if
the connection drops:

```js
const source = new EventSource("/countdown");
source.addEventListener("tick", (e) => console.log(e.data));
```

On the server, a handler returns [`Sse`](crate::Sse) with a stream of [`Event`]s:

```rust
use std::time::Duration;

use monet::{Control, Request, Sse, rt::time::sleep, sse::Event, stream};

async fn countdown(_req: Request, control: &Control) -> Sse {
    let events = stream::unfold(3, async |n| {
        sleep(Duration::from_secs(1)).await;
        (n > 0).then(|| (Event::new().event("tick").data(n.to_string()), n - 1))
    });
    Sse::new(events, control.shutdown_triggered()).keep_alive(Duration::from_secs(15))
}
```

The response ends when the stream ends, or when the future in the second argument resolves.
[`Sse::keep_alive`](crate::Sse::keep_alive) sends a comment whenever the stream has been quiet for
that long, so proxies don't close an idle connection.

# Events

An [`Event`] carries text in [`data`](Event::data), or JSON in [`json_data`](Event::json_data). It
can also have a name, which picks the listener in the browser, an [`id`](Event::id) that the
browser sends back in `Last-Event-ID` when it reconnects, and a [`retry`](Event::retry) delay
before it does:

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

An open event stream holds up a graceful stop until its timeout runs out. Passing
[`Control::shutdown_triggered`](crate::Control::shutdown_triggered), as above, ends it as soon as
the stop starts. Browsers then reconnect, either to this server once it's back or to another one
behind the same address.

To say goodbye first, a stream can end itself on shutdown, and pass [`std::future::pending`] so
that only the stream decides when to end:

```rust
use monet::{Control, Request, Sse, sse::Event, stream::{self, StreamExt}};

async fn feed(_req: Request, control: &Control) -> Sse {
    let events = stream::pending()
        .take_until(control.shutdown_triggered())
        .chain(stream::once(async { Event::new().event("bye") }));
    Sse::new(events, std::future::pending())
}
```
