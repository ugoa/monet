#![doc = include_str!("docs/grpc.md")]

use std::{
    convert::Infallible,
    fmt,
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll, ready},
};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::{Stream, StreamExt, stream::LocalBoxStream};
use http::{HeaderMap, HeaderValue, header};
use http_body::{Body as _, Frame};
use http_body_util::BodyExt;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use prost::Message;

use crate::{
    body::Body,
    response::{IntoResponse, Response},
};

const CONTENT_TYPE: &str = "application/grpc";

/// Each message starts with one byte that says if it is compressed, then four for its length.
const PREFIX_LEN: usize = 5;

/// The status codes of gRPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Ok = 0,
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

/// The outcome of a call. As an error, it ends the call with its code and message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub code: Code,
    pub message: String,
}

impl Status {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn to_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::with_capacity(2);
        headers.insert("grpc-status", HeaderValue::from(self.code as i32));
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
        let mut headers = self.to_headers();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
        headers.into_response()
    }
}

/// gRPC sends `grpc-message` with every byte outside printable ASCII, and `%`, as `%XX`.
const GRPC_MESSAGE: &AsciiSet = &CONTROLS.add(b'%');

fn percent_encode(message: &str) -> HeaderValue {
    let encoded = utf8_percent_encode(message, GRPC_MESSAGE).to_string();
    HeaderValue::try_from(encoded).expect(crate::NEVER_FAIL)
}

/// A reply of one message.
#[must_use]
pub struct Reply<T>(pub T);

impl<T: Message + 'static> IntoResponse for Reply<T> {
    fn into_response(self) -> Response {
        ReplyStream(futures_util::stream::iter([Ok(self.0)])).into_response()
    }
}

/// A reply that sends the messages of a stream. An error ends it with that status.
#[must_use]
pub struct ReplyStream<S>(pub S);

impl<S, T> IntoResponse for ReplyStream<S>
where
    S: Stream<Item = Result<T, Status>> + 'static,
    T: Message + 'static,
{
    fn into_response(self) -> Response {
        let body = ReplyBody {
            messages: self.0.map(|item| item.and_then(encode)).boxed_local(),
            done: false,
        };
        let headers = [(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE))];
        (headers, Body::new(body)).into_response()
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

/// Sends each message as a data frame, then the status as trailers.
struct ReplyBody {
    messages: LocalBoxStream<'static, Result<Bytes, Status>>,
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
        let frame = match ready!(self.messages.poll_next_unpin(cx)) {
            Some(Ok(message)) => Frame::data(message),
            Some(Err(status)) => {
                self.done = true;
                Frame::trailers(status.to_headers())
            }
            None => {
                self.done = true;
                Frame::trailers(Status::new(Code::Ok, "").to_headers())
            }
        };
        Poll::Ready(Some(Ok(frame)))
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
