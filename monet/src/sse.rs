#![doc = include_str!("docs/sse.md")]

use std::{
    convert::Infallible,
    fmt::Write,
    pin::Pin,
    task::{Context, Poll},
    time::{Duration, Instant},
};

use bytes::{Bytes, BytesMut};
use futures::{Stream, StreamExt, future::LocalBoxFuture};
use http::{HeaderValue, header};
use http_body::Frame;
use serde::Serialize;

use crate::{
    body::Body,
    response::{IntoResponse, Response},
    runtime,
};

/// A response that sends the events of a stream.
#[must_use]
pub struct Sse {
    events: Pin<Box<dyn Stream<Item = Event>>>,
    until: LocalBoxFuture<'static, ()>,
    keep_alive: Option<Duration>,
}

impl Sse {
    /// Sends `events` until they end or `until` resolves. Pass
    /// [`Control::shutdown_triggered`](crate::Control::shutdown_triggered) so that the stream
    /// ends when the server starts a graceful stop, or [`std::future::pending`] to let `events`
    /// decide when to end.
    pub fn new(
        events: impl Stream<Item = Event> + 'static,
        until: impl Future<Output = ()> + 'static,
    ) -> Self {
        Self {
            events: Box::pin(events),
            until: Box::pin(until),
            keep_alive: None,
        }
    }

    /// Sends an empty comment after each `interval` without an event, so that proxies don't close
    /// the idle connection.
    pub fn keep_alive(mut self, interval: Duration) -> Self {
        self.keep_alive = Some(interval);
        self
    }
}

impl IntoResponse for Sse {
    fn into_response(self) -> Response {
        let body = SseBody {
            events: self.events,
            keep_alive: self.keep_alive.map(|interval| KeepAlive {
                interval,
                next: Box::pin(runtime::sleep(interval)),
                last_sent: Instant::now(),
            }),
            until: self.until,
            done: false,
        };
        let headers = [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(mime::TEXT_EVENT_STREAM.as_ref()),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ];
        (headers, Body::new(body)).into_response()
    }
}

struct SseBody {
    events: Pin<Box<dyn Stream<Item = Event>>>,
    keep_alive: Option<KeepAlive>,
    until: LocalBoxFuture<'static, ()>,
    done: bool,
}

struct KeepAlive {
    interval: Duration,
    next: LocalBoxFuture<'static, ()>,
    /// When the last event or comment went out. An event only moves this: the timer, once it
    /// fires, sets itself again for the rest of the interval, so there is one timer per interval
    /// and not one per event.
    last_sent: Instant,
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
        if self.until.as_mut().poll(cx).is_ready() {
            self.done = true;
            return Poll::Ready(None);
        }
        match self.events.poll_next_unpin(cx) {
            Poll::Ready(Some(event)) => {
                if let Some(keep_alive) = &mut self.keep_alive {
                    keep_alive.last_sent = Instant::now();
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
                loop {
                    if keep_alive.next.as_mut().poll(cx).is_pending() {
                        return Poll::Pending;
                    }
                    let silent = keep_alive.last_sent.elapsed();
                    if silent >= keep_alive.interval {
                        keep_alive.last_sent = Instant::now();
                        keep_alive.next = Box::pin(runtime::sleep(keep_alive.interval));
                        // Poll the new timer once, so that it wakes this body.
                        let _ = keep_alive.next.as_mut().poll(cx);
                        return Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b":\n\n")))));
                    }
                    // An event went out since the timer was set: wait for the rest of the interval.
                    keep_alive.next = Box::pin(runtime::sleep(keep_alive.interval - silent));
                }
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

    /// Adds `data` to the event.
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

    /// Sets the event's type. The default event is a `message`.
    pub fn event(mut self, name: impl AsRef<str>) -> Self {
        let name = name.as_ref();
        assert!(
            !name.contains(['\r', '\n']),
            "an event's name can't have a line break: {name:?}"
        );
        self.field("event", name);
        self
    }

    /// Sets the event's ID. A browser that reconnects sends the last ID that it saw in the
    /// `Last-Event-ID` header, so the server can continue where the stream left off.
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

    /// Adds a comment, which helps when you read the stream by hand. Clients ignore it.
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

/// The lines of `text`, split at `\r\n`, `\r` or `\n`, depending on the event stream format.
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
