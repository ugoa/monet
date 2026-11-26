//! Server-sent events: a response that sends the client events, one at a time, for as long as it
//! stays open. A browser reads them with `EventSource`, and reconnects on its own when the stream
//! ends.
//!
//! ```
//! use std::time::Duration;
//!
//! use futures_util::stream;
//! use monet::{
//!     Request,
//!     rt::time::sleep,
//!     sse::{Event, Sse},
//! };
//!
//! async fn countdown(_req: Request) -> Sse<impl futures_util::Stream<Item = Event>> {
//!     let events = stream::unfold(3, async |n| {
//!         sleep(Duration::from_secs(1)).await;
//!         (n > 0).then(|| (Event::new().event("tick").data(n.to_string()), n - 1))
//!     });
//!     Sse::new(events).keep_alive(Duration::from_secs(15))
//! }
//! ```
//!
//! An event stream ends when the server starts a graceful stop, so that open pages don't keep
//! the stop waiting until its timeout. Browsers then reconnect, to this server once it is back or
//! to another one.
//!
//! A handler that also takes states returns `Sse<impl Stream<Item = Event> + use<>>`. Without
//! `use<>`, Rust ties the returned stream to the borrow of the states, and the function can't be
//! used as a handler.

use std::{
    convert::Infallible,
    fmt::Write,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt};
use http::{HeaderValue, header};
use http_body::Frame;
use serde::Serialize;

use crate::{
    body::Body,
    response::{IntoResponse, Response},
    runtime, shutdown,
};

/// A response that sends the events of a stream. It ends when the stream ends, or when the server
/// starts a graceful stop.
#[must_use]
pub struct Sse<S> {
    events: S,
    keep_alive: Option<Duration>,
}

impl<S> Sse<S>
where
    S: Stream<Item = Event> + 'static,
{
    pub fn new(events: S) -> Self {
        Self {
            events,
            keep_alive: None,
        }
    }

    /// Sends an empty comment after `interval` without an event. Proxies often close a response
    /// that has been silent for a while, often after a minute, and the comment keeps it open. It
    /// is off by default.
    pub fn keep_alive(mut self, interval: Duration) -> Self {
        self.keep_alive = Some(interval);
        self
    }
}

impl<S> IntoResponse for Sse<S>
where
    S: Stream<Item = Event> + 'static,
{
    fn into_response(self) -> Response {
        let body = SseBody {
            events: Box::pin(self.events),
            keep_alive: self.keep_alive.map(|interval| KeepAlive {
                interval,
                next: Box::pin(runtime::sleep(interval)),
            }),
            stopping: shutdown::worker_stopping()
                .map(|stopping| Box::pin(stopping) as Pin<Box<dyn Future<Output = ()>>>),
            done: false,
        };
        let mut resp = Response::new(Body::new(body));
        let headers = resp.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(mime::TEXT_EVENT_STREAM.as_ref()),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        resp
    }
}

struct SseBody {
    events: Pin<Box<dyn Stream<Item = Event>>>,
    keep_alive: Option<KeepAlive>,
    stopping: Option<Pin<Box<dyn Future<Output = ()>>>>,
    done: bool,
}

struct KeepAlive {
    interval: Duration,
    next: Pin<Box<dyn Future<Output = ()>>>,
}

impl http_body::Body for SseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.done {
            return Poll::Ready(None);
        }
        if let Some(stopping) = &mut self.stopping
            && stopping.as_mut().poll(cx).is_ready()
        {
            self.done = true;
            return Poll::Ready(None);
        }
        match self.events.poll_next_unpin(cx) {
            Poll::Ready(Some(event)) => {
                if let Some(keep_alive) = &mut self.keep_alive {
                    keep_alive.next = Box::pin(runtime::sleep(keep_alive.interval));
                }
                Poll::Ready(Some(Ok(Frame::data(event.into_bytes()))))
            }
            Poll::Ready(None) => {
                self.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => {
                let Some(keep_alive) = &mut self.keep_alive else {
                    return Poll::Pending;
                };
                if keep_alive.next.as_mut().poll(cx).is_pending() {
                    return Poll::Pending;
                }
                keep_alive.next = Box::pin(runtime::sleep(keep_alive.interval));
                // Poll the new timer once, so that it wakes this body.
                let _ = keep_alive.next.as_mut().poll(cx);
                Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b":\n\n")))))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }
}

/// One event of an [`Sse`] stream. Each method adds a field, in the order of the calls.
#[derive(Clone, Debug, Default)]
#[must_use]
pub struct Event(BytesMut);

impl Event {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `data` to the event. A browser's `EventSource` hands it to the page as the
    /// `data` of a `message` event, or of the event named by [`event`](Self::event). Text with
    /// several lines is sent as several `data` fields, which the client joins with `\n` again, and
    /// so does a second call.
    pub fn data(mut self, data: impl AsRef<str>) -> Self {
        for line in lines(data.as_ref()) {
            self.field("data", line);
        }
        self
    }

    /// Adds `value`, serialized as JSON, to the event's data.
    pub fn json_data(self, value: &impl Serialize) -> Result<Self, serde_json::Error> {
        Ok(self.data(serde_json::to_string(value)?))
    }

    /// The event's type, which a page listens for with `addEventListener(name, ..)`. Without
    /// one, the event is a `message`.
    ///
    /// # Panics
    ///
    /// Panics if `name` has a line break.
    pub fn event(mut self, name: impl AsRef<str>) -> Self {
        let name = name.as_ref();
        assert!(
            !name.contains(['\r', '\n']),
            "an event's name can't have a line break: {name:?}"
        );
        self.field("event", name);
        self
    }

    /// The event's ID. A browser that reconnects sends the last ID that it saw in the
    /// `Last-Event-ID` header, so the server can continue where the stream left off.
    ///
    /// # Panics
    ///
    /// Panics if `id` has a line break or a NUL character.
    pub fn id(mut self, id: impl AsRef<str>) -> Self {
        let id = id.as_ref();
        assert!(
            !id.contains(['\r', '\n', '\0']),
            "an event's ID can't have a line break or a NUL: {id:?}"
        );
        self.field("id", id);
        self
    }

    /// How long a browser waits before it reconnects, once the stream ends.
    pub fn retry(mut self, delay: Duration) -> Self {
        self.field("retry", &delay.as_millis().to_string());
        self
    }

    /// A comment, which the client ignores. It can help when reading the stream by hand.
    pub fn comment(mut self, text: impl AsRef<str>) -> Self {
        for line in lines(text.as_ref()) {
            self.field("", line);
        }
        self
    }

    fn field(&mut self, name: &str, value: &str) {
        let _ = writeln!(self.0, "{name}: {value}");
    }

    fn into_bytes(mut self) -> Bytes {
        self.0.extend_from_slice(b"\n");
        self.0.freeze()
    }
}

/// The lines of `text`, split at `\r\n`, `\r` or `\n`, as the event stream format does.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let text = rest?;
        match text.find(['\r', '\n']) {
            Some(end) => {
                let skip = if text[end..].starts_with("\r\n") {
                    2
                } else {
                    1
                };
                rest = Some(&text[end + skip..]);
                Some(&text[..end])
            }
            None => {
                rest = None;
                Some(text)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::stream;
    use http_body_util::BodyExt;
    use serde_json::json;

    use super::{Event, Sse};
    use crate::{IntoResponse, runtime};

    fn text(event: Event) -> String {
        String::from_utf8(event.into_bytes().to_vec()).unwrap()
    }

    #[test]
    fn an_event_has_its_fields_in_the_order_they_were_added() {
        let event = Event::new()
            .event("update")
            .id("7")
            .retry(Duration::from_secs(3))
            .comment("one\ntwo")
            .data("a\r\nb\rc\n");
        assert_eq!(
            text(event),
            "event: update\nid: 7\nretry: 3000\n: one\n: two\n\
             data: a\ndata: b\ndata: c\ndata: \n\n"
        );
        let event = Event::new().json_data(&json!({ "n": "x\ny" })).unwrap();
        assert_eq!(text(event), "data: {\"n\":\"x\\ny\"}\n\n");
    }

    #[test]
    #[should_panic(expected = "line break")]
    fn an_event_name_with_a_line_break_panics() {
        let _ = Event::new().event("a\nb");
    }

    #[test]
    fn a_stream_of_events_is_an_event_stream_response() {
        let events = stream::iter([Event::new().data("one"), Event::new().data("two")]);
        let resp = Sse::new(events).into_response();
        assert_eq!(resp.headers()["content-type"], "text/event-stream");
        assert_eq!(resp.headers()["cache-control"], "no-cache");
        let body = runtime::block_on(resp.into_body().collect()).unwrap();
        assert_eq!(body.to_bytes(), "data: one\n\ndata: two\n\n");
    }

    #[test]
    fn a_silent_stream_sends_keep_alive_comments() {
        let resp = Sse::new(stream::pending())
            .keep_alive(Duration::from_millis(20))
            .into_response();
        let mut body = resp.into_body();
        runtime::block_on(async {
            for _ in 0..2 {
                let frame = body.frame().await.unwrap().unwrap();
                assert_eq!(frame.into_data().unwrap(), ":\n\n");
            }
        });
    }
}
