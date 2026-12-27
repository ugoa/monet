#![doc = include_str!("docs/grpc.md")]

use std::{
    cell::RefCell,
    convert::Infallible,
    fmt,
    marker::PhantomData,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures::{Stream, StreamExt, future::LocalBoxFuture, stream::LocalBoxStream};
use futures_concurrency::future::Race;
use http::{HeaderMap, HeaderName, HeaderValue, header};
use http_body::{Body as _, Frame};
use http_body_util::BodyExt;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use prost::Message;

use crate::{
    body::Body,
    error::BodyError,
    response::{IntoHeaders, IntoResponse, Response},
    runtime,
};

mod health;
mod reflection;

pub use health::{Health, ServingStatus};
pub use reflection::Reflection;

const CONTENT_TYPE: &str = "application/grpc";

pub(crate) const DEFAULT_MESSAGE_LIMIT: usize = 4 * 1024 * 1024;

/// Each message starts with one byte that says if it is compressed, then four for its length.
const PREFIX_LEN: usize = 5;

/// gRPC's status codes for a call that fails. OK isn't one of them, since a call that succeeds ends
/// with OK on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Cancelled = 1,
    Unknown = 2,
    InvalidArgument = 3,
    DeadlineExceeded = 4,
    NotFound = 5,
    AlreadyExists = 6,
    PermissionDenied = 7,
    ResourceExhausted = 8,
    FailedPrecondition = 9,
    Aborted = 10,
    OutOfRange = 11,
    Unimplemented = 12,
    Internal = 13,
    Unavailable = 14,
    DataLoss = 15,
    Unauthenticated = 16,
}

/// An error that ends a call, so its code is never OK. The client gets the code, the message and
/// the trailers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub code: Code,
    pub message: String,
    trailers: Pairs,
}

impl Status {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            trailers: Ok(HeaderMap::new()),
        }
    }

    /// Adds pairs to the trailers that end the call. An invalid pair turns the status into
    /// `INTERNAL`.
    pub fn trailers(mut self, pairs: impl IntoHeaders) -> Self {
        add(&mut self.trailers, pairs);
        self
    }

    fn into_trailers(self) -> HeaderMap {
        let mut headers = match self.trailers {
            Ok(headers) => headers,
            Err(e) => return invalid_trailers(e),
        };
        headers.insert("grpc-status", HeaderValue::from(self.code as i32));
        headers.remove("grpc-message");
        if !self.message.is_empty() {
            let encoded = utf8_percent_encode(&self.message, GRPC_MESSAGE).to_string();
            let encoded = HeaderValue::try_from(encoded).expect(crate::NEVER_FAIL);
            headers.insert("grpc-message", encoded);
        }
        headers
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for Status {}

/// A call that ends before any message: the status goes in the headers, with an empty body.
impl IntoResponse for Status {
    fn into_response(self) -> Response {
        let mut headers = self.into_trailers();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
        headers.into_response()
    }
}

/// Trailers, or the error of the first pair that isn't valid.
type Pairs = Result<HeaderMap, String>;

fn add(pairs: &mut Pairs, more: impl IntoHeaders) {
    let current = std::mem::replace(pairs, Ok(HeaderMap::new()));
    *pairs = current.and_then(|mut headers| {
        headers.extend(more.into_headers()?);
        Ok(headers)
    });
}

fn invalid_trailers(error: String) -> HeaderMap {
    Status::new(Code::Internal, format!("invalid trailers: {error}")).into_trailers()
}

/// The last frame of a reply: its trailers, then the status, which they can't override.
fn last_frame(pairs: Pairs, error: Option<Status>) -> HeaderMap {
    let mut headers = match pairs {
        Ok(headers) => headers,
        Err(e) => return invalid_trailers(e),
    };
    match error {
        Some(status) => headers.extend(status.into_trailers()),
        None => {
            headers.insert("grpc-status", HeaderValue::from_static("0"));
            headers.remove("grpc-message");
        }
    }
    headers
}

/// gRPC sends `grpc-message` with every byte outside printable ASCII, and `%`, as `%XX`.
const GRPC_MESSAGE: &AsciiSet = &CONTROLS.add(b'%');

/// A reply of one message.
#[must_use]
pub struct Reply<T> {
    message: T,
    trailers: Pairs,
}

impl<T> Reply<T> {
    pub fn new(message: T) -> Self {
        Self {
            message,
            trailers: Ok(HeaderMap::new()),
        }
    }

    /// Adds pairs to the trailers that follow the message. An invalid pair ends the call with
    /// `INTERNAL` instead.
    pub fn trailers(mut self, pairs: impl IntoHeaders) -> Self {
        add(&mut self.trailers, pairs);
        self
    }
}

impl<T: Message + 'static> IntoResponse for Reply<T> {
    fn into_response(self) -> Response {
        let messages = encode_all(futures::stream::iter([Ok(self.message)]));
        let trailers = Trailers(Rc::new(RefCell::new(self.trailers)));
        // One message that is ready at once, so it needs no end on shutdown.
        reply(messages, trailers, None)
    }
}

/// A reply that sends the messages of a stream. If the stream yields an error, the reply ends with
/// that status.
#[must_use]
pub struct ReplyStream {
    messages: LocalBoxStream<'static, Result<Bytes, Status>>,
    until: LocalBoxFuture<'static, ()>,
    trailers: Trailers,
}

impl ReplyStream {
    /// Sends `messages` until they run out or `until` resolves, which ends the reply with
    /// `UNAVAILABLE`. Pass [`Control::shutdown_triggered`](crate::Control::shutdown_triggered) to
    /// end the reply when the server starts a graceful stop, or [`std::future::pending`] to let
    /// `messages` decide when to end.
    pub fn new<T: Message + 'static>(
        messages: impl Stream<Item = Result<T, Status>> + 'static,
        until: impl Future<Output = ()> + 'static,
    ) -> Self {
        Self {
            messages: encode_all(messages),
            until: Box::pin(until),
            trailers: Trailers::new(),
        }
    }

    /// Sends the pairs in `trailers` after the last message, as they are when the stream ends.
    pub fn trailers(mut self, trailers: Trailers) -> Self {
        self.trailers = trailers;
        self
    }
}

impl IntoResponse for ReplyStream {
    fn into_response(self) -> Response {
        reply(self.messages, self.trailers, Some(self.until))
    }
}

fn encode_all<T: Message + 'static>(
    messages: impl Stream<Item = Result<T, Status>> + 'static,
) -> LocalBoxStream<'static, Result<Bytes, Status>> {
    messages.map(|item| item.and_then(encode)).boxed_local()
}

fn reply(
    messages: LocalBoxStream<'static, Result<Bytes, Status>>,
    trailers: Trailers,
    until: Option<LocalBoxFuture<'static, ()>>,
) -> Response {
    let body = ReplyBody {
        messages,
        trailers,
        until,
        done: false,
    };
    let headers = [(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE))];
    (headers, Body::new(body)).into_response()
}

/// Pairs that a [`ReplyStream`] sends after its last message. All clones share the same pairs, so a
/// stream can add to them while it runs. Pairs added after the stream ends are lost.
#[derive(Clone, Debug)]
pub struct Trailers(Rc<RefCell<Pairs>>);

impl Trailers {
    pub fn new() -> Self {
        Self(Rc::new(RefCell::new(Ok(HeaderMap::new()))))
    }

    /// Sets the pair. An invalid pair ends the call with `INTERNAL`.
    pub fn insert<K, V>(&self, name: K, value: V)
    where
        K: TryInto<HeaderName>,
        K::Error: fmt::Display,
        V: TryInto<HeaderValue>,
        V::Error: fmt::Display,
    {
        add(&mut self.0.borrow_mut(), [(name, value)]);
    }

    fn take(&self) -> Pairs {
        std::mem::replace(&mut self.0.borrow_mut(), Ok(HeaderMap::new()))
    }
}

impl Default for Trailers {
    fn default() -> Self {
        Self::new()
    }
}

fn encode(message: impl Message) -> Result<Bytes, Status> {
    let len = message.encoded_len();
    let Ok(prefix) = u32::try_from(len) else {
        return Err(Status::new(
            Code::ResourceExhausted,
            "a reply message is larger than 4 GiB",
        ));
    };
    let mut buf = BytesMut::with_capacity(PREFIX_LEN + len);
    buf.put_u8(0);
    buf.put_u32(prefix);
    message.encode(&mut buf).expect(crate::NEVER_FAIL);
    Ok(buf.freeze())
}

/// Sends each message as a data frame, then the trailers and the status. A stream ends with
/// `UNAVAILABLE`, which clients retry, once its `until` resolves.
struct ReplyBody {
    messages: LocalBoxStream<'static, Result<Bytes, Status>>,
    trailers: Trailers,
    until: Option<LocalBoxFuture<'static, ()>>,
    done: bool,
}

impl http_body::Body for ReplyBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.done {
            return Poll::Ready(None);
        }
        let stopped = (self.until.as_mut()).is_some_and(|until| until.as_mut().poll(cx).is_ready());
        let error = if stopped {
            Some(Status::new(
                Code::Unavailable,
                "the server is shutting down",
            ))
        } else {
            match ready!(self.messages.poll_next_unpin(cx)) {
                Some(Ok(message)) => return Poll::Ready(Some(Ok(Frame::data(message)))),
                Some(Err(status)) => Some(status),
                None => None,
            }
        };
        self.done = true;
        let trailers = last_frame(self.trailers.take(), error);
        Poll::Ready(Some(Ok(Frame::trailers(trailers))))
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }
}

/// The messages of a request, from [`Request::into_grpc_stream`](crate::Request::into_grpc_stream).
pub struct Streaming<T> {
    body: Body,
    buf: BytesMut,
    /// The largest message, in bytes.
    limit: usize,
    done: bool,
    message: PhantomData<fn() -> T>,
}

impl<T> Streaming<T> {
    pub(crate) fn new(body: Body, limit: usize) -> Self {
        Self {
            body,
            buf: BytesMut::new(),
            limit,
            done: false,
            message: PhantomData,
        }
    }

    /// Ends the stream with an error.
    fn fail(&mut self, code: Code, message: impl Into<String>) -> Status {
        self.done = true;
        self.buf.clear();
        Status::new(code, message)
    }
}

impl<T: Message + Default> Streaming<T> {
    /// Takes the next message out of `buf`, once it holds the whole message.
    fn next_message(&mut self) -> Option<Result<T, Status>> {
        if self.buf.len() < PREFIX_LEN {
            return None;
        }
        if self.buf[0] != 0 {
            let status = self.fail(Code::Unimplemented, "compressed messages aren't supported");
            return Some(Err(status));
        }
        let len = u32::from_be_bytes([self.buf[1], self.buf[2], self.buf[3], self.buf[4]]) as usize;
        if len > self.limit {
            let message = format!("a message is larger than the limit of {} bytes", self.limit);
            return Some(Err(self.fail(Code::ResourceExhausted, message)));
        }
        if self.buf.len() < PREFIX_LEN + len {
            return None;
        }
        self.buf.advance(PREFIX_LEN);
        let message = self.buf.split_to(len);
        Some(
            T::decode(message)
                .map_err(|e| Status::new(Code::Internal, format!("cannot decode a message: {e}"))),
        )
    }
}

impl<T: Message + Default> Stream for Streaming<T> {
    type Item = Result<T, Status>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(message) = this.next_message() {
                return Poll::Ready(Some(message));
            }
            if this.done {
                if this.buf.is_empty() {
                    return Poll::Ready(None);
                }
                let status = this.fail(Code::Internal, "the request ends inside a message");
                return Poll::Ready(Some(Err(status)));
            }
            match ready!(Pin::new(&mut this.body).poll_frame(cx)) {
                // The client's trailers carry nothing that a handler reads.
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        this.buf.extend_from_slice(&data);
                    }
                }
                Some(Err(e)) => {
                    let status = this.fail(Code::Internal, format!("cannot read the request: {e}"));
                    return Poll::Ready(Some(Err(status)));
                }
                None => this.done = true,
            }
        }
    }
}

/// A gRPC call, which always gets a gRPC status, and ends at the client's deadline.
pub(crate) struct GrpcCall {
    deadline: Option<Instant>,
}

impl GrpcCall {
    /// The call that a request makes, if it is a gRPC one.
    pub(crate) fn of(headers: &HeaderMap) -> Option<Self> {
        let timeout = headers
            .get("grpc-timeout")
            .and_then(|value| value.to_str().ok())
            .and_then(parse_timeout);
        is_grpc(headers).then(|| Self {
            deadline: timeout.and_then(|timeout| Instant::now().checked_add(timeout)),
        })
    }
}

/// Runs a handler, but stops it with `DEADLINE_EXCEEDED` once the call's deadline passes.
pub(crate) async fn until_deadline<E>(
    call: Option<&GrpcCall>,
    handler: impl Future<Output = Result<Response, E>>,
) -> Result<Response, E> {
    let Some(deadline) = call.and_then(|call| call.deadline) else {
        return handler.await;
    };
    let expired = async {
        runtime::sleep(deadline.saturating_duration_since(Instant::now())).await;
        Ok(deadline_exceeded().into_response())
    };
    (handler, expired).race().await
}

/// Makes the response of a call a gRPC one, whose reply stream ends at the deadline.
pub(crate) async fn finish(call: &GrpcCall, response: Response) -> Response {
    let response = into_status(response).await;
    match call.deadline {
        // A status in the headers already ended the call.
        Some(deadline) if !response.headers().contains_key("grpc-status") => {
            let expired = runtime::sleep(deadline.saturating_duration_since(Instant::now()));
            response.map(|inner| {
                Body::new(DeadlineBody {
                    inner,
                    expired: Box::pin(expired),
                    done: false,
                })
            })
        }
        _ => response,
    }
}

fn deadline_exceeded() -> Status {
    Status::new(Code::DeadlineExceeded, "the call passed its deadline")
}

/// Reads `grpc-timeout`: up to 8 digits, then H, M, S, m, u or n for hours down to nanoseconds.
fn parse_timeout(value: &str) -> Option<Duration> {
    let (digits, unit) = value.split_at(value.len().checked_sub(1)?);
    if digits.is_empty() || digits.len() > 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = digits.parse().ok()?;
    Some(match unit {
        "H" => Duration::from_secs(n * 3600),
        "M" => Duration::from_secs(n * 60),
        "S" => Duration::from_secs(n),
        "m" => Duration::from_millis(n),
        "u" => Duration::from_micros(n),
        "n" => Duration::from_nanos(n),
        _ => return None,
    })
}

/// Ends a reply with `DEADLINE_EXCEEDED` if the deadline passes before its trailers.
struct DeadlineBody {
    inner: Body,
    expired: LocalBoxFuture<'static, ()>,
    done: bool,
}

impl http_body::Body for DeadlineBody {
    type Data = Bytes;
    type Error = BodyError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BodyError>>> {
        if self.done {
            return Poll::Ready(None);
        }
        if self.expired.as_mut().poll(cx).is_ready() {
            self.done = true;
            let trailers = deadline_exceeded().into_trailers();
            return Poll::Ready(Some(Ok(Frame::trailers(trailers))));
        }
        let frame = ready!(Pin::new(&mut self.inner).poll_frame(cx));
        match &frame {
            Some(Ok(frame)) if !frame.is_trailers() => {}
            _ => self.done = true,
        }
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }
}

pub(crate) fn is_grpc(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == CONTENT_TYPE || value.starts_with("application/grpc+"))
}

/// Turns a response to a gRPC call that isn't gRPC, such as a 404 from the router, a rejection or
/// a handler's plain text, into a status, which gRPC clients read. The codes follow gRPC's mapping
/// of HTTP statuses.
pub(crate) async fn into_status(response: Response) -> Response {
    if is_grpc(response.headers()) {
        return response;
    }
    let status = response.status();
    let code = match status.as_u16() {
        400 => Code::Internal,
        401 => Code::Unauthenticated,
        403 => Code::PermissionDenied,
        404 => Code::Unimplemented,
        429 | 502 | 503 | 504 => Code::Unavailable,
        _ => Code::Unknown,
    };
    // A short body, such as a rejection's text, explains the status.
    let body = response.into_body();
    let text = match body.size_hint().upper() {
        Some(len) if len <= 1024 => body.collect().await.ok().map(|body| body.to_bytes()),
        _ => None,
    };
    let message = match text {
        Some(text) if !text.is_empty() => {
            format!("HTTP {status}: {}", String::from_utf8_lossy(&text))
        }
        _ => format!("HTTP {status}"),
    };
    Status::new(code, message).into_response()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::parse_timeout;

    #[test]
    fn a_timeout_has_up_to_8_digits_and_a_unit() {
        let cases = [
            ("1H", Some(Duration::from_secs(3600))),
            ("2M", Some(Duration::from_secs(120))),
            ("3S", Some(Duration::from_secs(3))),
            ("4m", Some(Duration::from_millis(4))),
            ("5u", Some(Duration::from_micros(5))),
            ("99999999n", Some(Duration::from_nanos(99_999_999))),
            ("123456789S", None),
            ("S", None),
            ("1", None),
            ("", None),
            ("1s", None),
            ("-1S", None),
            ("1.5S", None),
        ];
        for (value, expected) in cases {
            assert_eq!(parse_timeout(value), expected, "{value:?}");
        }
    }
}
