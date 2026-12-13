#![doc = include_str!("docs/grpc.md")]

use std::{
    cell::RefCell,
    convert::Infallible,
    fmt,
    marker::PhantomData,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, ready},
};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::{Stream, StreamExt, stream::LocalBoxStream};
use http::{HeaderMap, HeaderName, HeaderValue, header};
use http_body::{Body as _, Frame};
use http_body_util::BodyExt;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use prost::Message;

use crate::{
    body::Body,
    response::{IntoHeaders, IntoResponse, Response},
};

const CONTENT_TYPE: &str = "application/grpc";

/// Each message starts with one byte that says if it is compressed, then four for its length.
const PREFIX_LEN: usize = 5;

/// The status codes of gRPC for a call that fails. OK isn't one of them: a call that succeeds ends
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

/// An error that ends a call: its code is never OK. The client gets the code, the message and the
/// trailers.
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
            headers.insert("grpc-message", percent_encode(&self.message));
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

fn percent_encode(message: &str) -> HeaderValue {
    let encoded = utf8_percent_encode(message, GRPC_MESSAGE).to_string();
    HeaderValue::try_from(encoded).expect(crate::NEVER_FAIL)
}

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
        let messages = futures_util::stream::iter([Ok(self.message)]);
        let trailers = Trailers(Rc::new(RefCell::new(self.trailers)));
        ReplyStream::new(messages)
            .trailers(trailers)
            .into_response()
    }
}

/// A reply that sends the messages of a stream. An error ends it with that status.
#[must_use]
pub struct ReplyStream<S> {
    messages: S,
    trailers: Trailers,
}

impl<S> ReplyStream<S> {
    pub fn new(messages: S) -> Self {
        Self {
            messages,
            trailers: Trailers::new(),
        }
    }

    /// Sends the pairs of `trailers` after the last message, as they are when the stream ends.
    pub fn trailers(mut self, trailers: Trailers) -> Self {
        self.trailers = trailers;
        self
    }
}

impl<S, T> IntoResponse for ReplyStream<S>
where
    S: Stream<Item = Result<T, Status>> + 'static,
    T: Message + 'static,
{
    fn into_response(self) -> Response {
        let body = ReplyBody {
            messages: self
                .messages
                .map(|item| item.and_then(encode))
                .boxed_local(),
            trailers: self.trailers,
            done: false,
        };
        let headers = [(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE))];
        (headers, Body::new(body)).into_response()
    }
}

/// Pairs that a [`ReplyStream`] sends after its last message. Its clones share the pairs, so a
/// stream can add them while it runs. Pairs added after the stream ends are lost.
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

/// Sends each message as a data frame, then the trailers and the status.
struct ReplyBody {
    messages: LocalBoxStream<'static, Result<Bytes, Status>>,
    trailers: Trailers,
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
        let error = match ready!(self.messages.poll_next_unpin(cx)) {
            Some(Ok(message)) => return Poll::Ready(Some(Ok(Frame::data(message)))),
            Some(Err(status)) => Some(status),
            None => None,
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
