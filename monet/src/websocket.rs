//! WebSockets, behind the `ws` feature.
//!
//! A handler checks the handshake with [`Request::into_websocket`], and answers with the response
//! that [`WebSocketUpgrade::on_upgrade`] returns. Once that response is sent, the connection is a
//! WebSocket, and the callback runs on the worker that served the request.
//!
//! With the `http2` feature, a client may also open a WebSocket over HTTP/2 (RFC 8441), with a
//! `CONNECT` request that monet routes as a `GET`. The socket is then one stream of the connection,
//! which keeps serving other requests beside it.
//!
//! ```no_run
//! use monet::{
//!     Request, Response,
//!     response::Result,
//!     websocket::{Message, WebSocket},
//! };
//!
//! async fn echo(req: Request) -> Result<Response> {
//!     Ok(req.into_websocket()?.on_upgrade(async |mut socket: WebSocket| {
//!         while let Some(Ok(msg)) = socket.recv().await {
//!             if let Message::Text(_) | Message::Binary(_) = msg {
//!                 if socket.send(msg).await.is_err() {
//!                     break;
//!                 }
//!             }
//!         }
//!     }))
//! }
//! ```
//!
//! The callback can also borrow the worker's states, as a handler does. The callback can wait for the server to stop with
//! [`WebSocket::server_stopping`], and end the socket with [`WebSocket::close`].
//!
//! Browsers let any website open a WebSocket to any server, with the user's cookies, so a socket
//! that relies on cookies should check where the page came from with
//! [`WebSocketUpgrade::allowed_origins`].

use std::{
    cell::Cell,
    future::Future,
    io,
    marker::PhantomData,
    panic::AssertUnwindSafe,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, ready},
    time::Duration,
};

use async_tungstenite::{
    WebSocketStream,
    tungstenite::{
        error::{CapacityError, ProtocolError},
        handshake::derive_accept_key,
        protocol::{Role, WebSocketConfig},
    },
};
use futures_util::{AsyncWrite, FutureExt, Sink, SinkExt, Stream, StreamExt};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use hyper::{
    body::Incoming,
    upgrade::{OnUpgrade, Upgraded},
};
use thiserror::Error as ThisError;

use crate::{
    Request, ShutdownHandle, States,
    error::{impl_rejection, reject},
    middleware::body_limit::DEFAULT_BODY_LIMIT,
    response::{IntoResponse, Response},
    state::StateMetadata,
    worker::Queue,
};

pub use async_tungstenite::tungstenite::{
    Bytes, Error, Message, Utf8Bytes,
    protocol::{CloseFrame, frame::coding::CloseCode},
};

/// Why [`Request::into_websocket`] failed.
#[derive(ThisError, Debug)]
#[non_exhaustive]
pub enum UpgradeError {
    #[error("A WebSocket handshake must be a GET request")]
    MethodNotGet,
    #[error("Expected a request with `Connection: upgrade` and `Upgrade: websocket`")]
    NotUpgradeRequest,
    #[error("Expected a request with `Sec-WebSocket-Version: 13`")]
    UnsupportedVersion,
    #[error("Expected a request with a `Sec-WebSocket-Key` header")]
    MissingKey,
    /// The connection can't be upgraded, for example because the request uses HTTP/1.0.
    #[error("This connection can't be upgraded to a WebSocket")]
    NotUpgradable,
    /// The request's `Origin` isn't one that [`WebSocketUpgrade::allowed_origins`] allows.
    #[error("This page may not open a WebSocket here")]
    OriginNotAllowed,
}

impl UpgradeError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::MethodNotGet => StatusCode::METHOD_NOT_ALLOWED,
            Self::NotUpgradeRequest | Self::UnsupportedVersion | Self::MissingKey => {
                StatusCode::BAD_REQUEST
            }
            Self::NotUpgradable => StatusCode::UPGRADE_REQUIRED,
            Self::OriginNotAllowed => StatusCode::FORBIDDEN,
        }
    }
}

impl_rejection!(UpgradeError, |err| {
    let status = err.status();
    let mut resp = reject(status, err.to_string());
    let headers = resp.headers_mut();
    if status == StatusCode::BAD_REQUEST || status == StatusCode::UPGRADE_REQUIRED {
        headers.insert(
            header::SEC_WEBSOCKET_VERSION,
            HeaderValue::from_static("13"),
        );
    }
    // HTTP requires a 426 to name the protocol to upgrade to.
    if status == StatusCode::UPGRADE_REQUIRED {
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
    resp
});

impl Request {
    /// Checks the request's WebSocket handshake. Call [`WebSocketUpgrade::on_upgrade`] on the
    /// result to accept it.
    pub fn into_websocket(mut self) -> Result<WebSocketUpgrade, UpgradeError> {
        let headers = self.headers();
        // Over HTTP/2, the handshake has no key to answer, and the stream carries the socket.
        let accept = if is_http2_handshake(&self) {
            check_version(headers)?;
            None
        } else {
            if self.method() != Method::GET {
                return Err(UpgradeError::MethodNotGet);
            }
            if !has_token(headers, header::CONNECTION, "upgrade")
                || !has_token(headers, header::UPGRADE, "websocket")
            {
                return Err(UpgradeError::NotUpgradeRequest);
            }
            check_version(headers)?;
            let Some(key) = headers.get(header::SEC_WEBSOCKET_KEY) else {
                return Err(UpgradeError::MissingKey);
            };
            Some(derive_accept_key(key.as_bytes()))
        };
        let offered = headers.get(header::SEC_WEBSOCKET_PROTOCOL).cloned();
        let origin = headers.get(header::ORIGIN).cloned();
        let on_upgrade = self.hyper_extensions_mut().remove::<OnUpgrade>();
        let (Some(on_upgrade), Some(slot)) = (on_upgrade, self.remove_ext::<Slot>()) else {
            return Err(UpgradeError::NotUpgradable);
        };
        Ok(WebSocketUpgrade {
            accept,
            offered,
            protocol: None,
            origin,
            max_message_size: DEFAULT_BODY_LIMIT,
            keepalive: None,
            on_upgrade,
            slot,
        })
    }
}

fn check_version(headers: &HeaderMap) -> Result<(), UpgradeError> {
    match headers.get(header::SEC_WEBSOCKET_VERSION) {
        Some(version) if version == "13" => Ok(()),
        _ => Err(UpgradeError::UnsupportedVersion),
    }
}

/// Whether the request is a WebSocket handshake over HTTP/2 (RFC 8441): a CONNECT request for the
/// `websocket` protocol, which monet routes as the GET that it stands for.
fn is_http2_handshake(req: &Request) -> bool {
    #[cfg(feature = "http2")]
    {
        *req.version() == http::Version::HTTP_2
            && req
                .hyper_extensions()
                .get::<hyper::ext::Protocol>()
                .is_some_and(|protocol| protocol.as_str().eq_ignore_ascii_case("websocket"))
    }
    #[cfg(not(feature = "http2"))]
    {
        let _ = req;
        false
    }
}

/// Whether one of the comma-separated values of `name` is `token`, ignoring case.
fn has_token(headers: &HeaderMap, name: HeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(token))
}

/// A checked WebSocket handshake, from [`Request::into_websocket`].
#[must_use]
pub struct WebSocketUpgrade {
    /// The answer to the key of an HTTP/1.1 handshake. A handshake over HTTP/2 has none.
    accept: Option<String>,
    offered: Option<HeaderValue>,
    protocol: Option<HeaderValue>,
    origin: Option<HeaderValue>,
    max_message_size: usize,
    keepalive: Option<Duration>,
    on_upgrade: OnUpgrade,
    slot: Slot,
}

impl WebSocketUpgrade {
    /// The subprotocols that the server speaks. The first one that the client offers in
    /// `Sec-WebSocket-Protocol`, in the client's order, is chosen and sent back. If the client
    /// offers none of them, no subprotocol is chosen.
    pub fn protocols<I>(mut self, protocols: I) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let ours: Vec<I::Item> = protocols.into_iter().collect();
        self.protocol = self
            .offered
            .as_ref()
            .and_then(|offered| offered.to_str().ok())
            .into_iter()
            .flat_map(|offered| offered.split(','))
            .map(str::trim)
            .find(|offered| ours.iter().any(|ours| ours.as_ref() == *offered))
            .and_then(|chosen| HeaderValue::from_str(chosen).ok());
        self
    }

    /// The subprotocol chosen by [`protocols`](Self::protocols), if any.
    pub fn protocol(&self) -> Option<&HeaderValue> {
        self.protocol.as_ref()
    }

    /// Rejects the handshake with a `403 Forbidden` unless its `Origin` is one of `origins`, such
    /// as `"https://example.com"`, compared without regard to case. Browsers always send `Origin`
    /// with a WebSocket handshake, so this stops other websites from opening a socket with the
    /// user's cookies. A request without `Origin` doesn't come from a browser, and is allowed.
    pub fn allowed_origins<I>(self, origins: I) -> Result<Self, UpgradeError>
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let Some(origin) = &self.origin else {
            return Ok(self);
        };
        let allowed = origin.to_str().is_ok_and(|origin| {
            origins
                .into_iter()
                .any(|allowed| allowed.as_ref().eq_ignore_ascii_case(origin))
        });
        if allowed {
            Ok(self)
        } else {
            Err(UpgradeError::OriginNotAllowed)
        }
    }

    /// The largest message, and the largest frame, that the client may send. It defaults to
    /// 2 MiB, like the request body limit. A larger message ends the socket: the client gets a
    /// `Close` with [`CloseCode::Size`] (1009), the connection is closed, and then
    /// [`WebSocket::recv`] returns an [`Error::Capacity`], and then `None`.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.max_message_size = bytes;
        self
    }

    /// Pings the client every `interval`, and ends the socket if the client sends nothing,
    /// not even the pong, before the next ping is due. This finds clients that went away without
    /// closing the socket, such as one that lost its network. It is off by default.
    ///
    /// Pings go out, and the client's silence is noticed, only while the socket is being read
    /// with [`recv`](WebSocket::recv) or as a `Stream`. The client's pongs are returned like any
    /// other message. Once the client is found silent, `recv` returns an [`Error::Io`] with
    /// [`io::ErrorKind::TimedOut`], and then `None`.
    pub fn keepalive(mut self, interval: Duration) -> Self {
        self.keepalive = Some(interval);
        self
    }

    /// Accepts the handshake. The returned `101 Switching Protocols` response must be the
    /// handler's response; once it is sent, `callback` runs with the WebSocket, on the worker that
    /// served the request. The callback needn't be `Send`.
    ///
    /// The callback takes the socket, then up to 23 of the worker's states, each as `&T`, in any
    /// order, as a handler does: `async |socket: WebSocket, rooms: &Rooms| { .. }`. Every
    /// parameter needs its type written out, the socket's too.
    ///
    /// # Panics
    ///
    /// Panics if the worker lacks one of the states, so the handler answers with a `500`.
    pub fn on_upgrade<M>(self, callback: impl IntoSocketCallback<M>) -> Response {
        let SocketCallback { run, needs } = callback.into_callback();
        self.slot.queue.check_states("on_upgrade", &needs);

        let on_upgrade = self.on_upgrade;
        let protocol = self.protocol.clone();
        let config = WebSocketConfig::default()
            .max_message_size(Some(self.max_message_size))
            .max_frame_size(Some(self.max_message_size));
        let keepalive = self.keepalive;
        self.slot.task.set(Some(Box::new(move |states: &States| {
            Box::pin(async move {
                let upgraded = match on_upgrade.await {
                    Ok(upgraded) => upgraded,
                    Err(e) => {
                        tracing::debug!("a WebSocket upgrade failed: {e}");
                        return;
                    }
                };
                let inner =
                    WebSocketStream::from_raw_socket(Io(upgraded), Role::Server, Some(config))
                        .await;
                let socket = WebSocket {
                    inner,
                    protocol,
                    ending: None,
                    keepalive: keepalive.map(Keepalive::new),
                    timed_out: false,
                    shutdown: states.expect::<ShutdownHandle>().clone(),
                };
                run(socket, states).await;
            })
        })));

        let mut resp = match self.accept {
            Some(accept) => {
                let accept = HeaderValue::try_from(accept).expect(crate::NEVER_FAIL);
                (
                    StatusCode::SWITCHING_PROTOCOLS,
                    [
                        (header::CONNECTION, HeaderValue::from_static("upgrade")),
                        (header::UPGRADE, HeaderValue::from_static("websocket")),
                        (header::SEC_WEBSOCKET_ACCEPT, accept),
                    ],
                )
                    .into_response()
            }
            // Over HTTP/2, a 200 turns the request's stream into the socket.
            None => StatusCode::OK.into_response(),
        };
        if let Some(protocol) = self.protocol {
            resp.headers_mut()
                .insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
        }
        resp
    }
}

/// An open WebSocket. Besides [`recv`](Self::recv) and [`send`](Self::send), it is a `Stream`
/// and a `Sink` of messages, so [`StreamExt::split`] gives a reader and a writer.
pub struct WebSocket {
    inner: WebSocketStream<Io>,
    protocol: Option<HeaderValue>,
    /// What the stream returns once the connection is closed: the client's `Close` message, held
    /// back until the reply is sent, or the error that ended the socket.
    ending: Option<Result<Message, Error>>,
    keepalive: Option<Keepalive>,
    /// Whether the client was found silent by the keepalive, which ends the stream.
    timed_out: bool,
    shutdown: ShutdownHandle,
}

/// The pings that [`WebSocketUpgrade::keepalive`] sends.
struct Keepalive {
    interval: Duration,
    next_ping: Pin<Box<dyn Future<Output = ()>>>,
    /// Whether the client has sent anything since the last ping.
    answered: bool,
    /// Whether the last ping still needs flushing.
    flushing: bool,
}

impl Keepalive {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            next_ping: Box::pin(crate::runtime::sleep(interval)),
            answered: true,
            flushing: false,
        }
    }
}

impl WebSocket {
    /// The next message, or `None` once the connection is closed. Pings are answered
    /// automatically, and still returned. When the client starts the closing handshake, the reply
    /// is sent and the connection is closed before its `Close` message is returned, so the
    /// callback may return right away.
    ///
    /// A message that the client got wrong ends the socket: the client gets a `Close` that says
    /// why, the connection is closed, and then this returns the error, and then `None`. The code is
    /// [`CloseCode::Size`] (1009) for a message over
    /// [`max_message_size`](WebSocketUpgrade::max_message_size), [`CloseCode::Invalid`] (1007) for
    /// text that isn't UTF-8, and [`CloseCode::Protocol`] (1002) for a frame that breaks the
    /// protocol.
    pub async fn recv(&mut self) -> Option<Result<Message, Error>> {
        self.next().await
    }

    pub async fn send(&mut self, msg: Message) -> Result<(), Error> {
        self.inner.send(msg).await
    }

    /// Starts the closing handshake, and waits for the client to finish it. Messages that
    /// arrive in the meantime are dropped.
    pub async fn close(&mut self, frame: Option<CloseFrame>) -> Result<(), Error> {
        self.inner.close(frame).await?;
        while self.next().await.is_some() {}
        Ok(())
    }

    /// Resolves when the server starts a graceful stop. An open socket keeps the stop waiting
    /// until the shutdown timeout, so a long-lived socket should race this future against its
    /// work, and then [`close`](Self::close) itself, usually with [`CloseCode::Away`]. The future
    /// doesn't borrow the socket.
    pub fn server_stopping(&self) -> impl Future<Output = ()> + 'static {
        self.shutdown.started()
    }

    /// The subprotocol chosen during the handshake, if any.
    pub fn protocol(&self) -> Option<&HeaderValue> {
        self.protocol.as_ref()
    }
}

impl Stream for WebSocket {
    type Item = Result<Message, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.timed_out {
            return Poll::Ready(None);
        }
        if self.ending.is_none() {
            let Poll::Ready(next) = self.inner.poll_next_unpin(cx) else {
                return self.poll_keepalive(cx);
            };
            if let Some(keepalive) = &mut self.keepalive {
                keepalive.answered = true;
            }
            match next {
                Some(Ok(msg @ Message::Close(_))) => self.ending = Some(Ok(msg)),
                // The stream ends after an error, so the socket can't go on. If the client caused
                // it, tell the client why before closing the connection, without waiting for its
                // reply.
                Some(Err(err)) => match closing_frame(&err) {
                    Some(frame) => {
                        let _ = self.inner.start_send_unpin(Message::Close(Some(frame)));
                        self.ending = Some(Err(err));
                    }
                    None => return Poll::Ready(Some(Err(err))),
                },
                None => {
                    let _ = ready!(Pin::new(self.inner.get_mut()).poll_close(cx));
                    return Poll::Ready(None);
                }
                other => return Poll::Ready(other),
            }
        }
        // As a server, tungstenite writes the reply but doesn't flush the connection, because it
        // expects the server to close it next. Closing the connection flushes the reply, which
        // matters on compio, where writes are buffered until they're flushed.
        let _ = ready!(self.inner.poll_flush_unpin(cx));
        let _ = ready!(Pin::new(self.inner.get_mut()).poll_close(cx));
        Poll::Ready(self.ending.take())
    }
}

/// The `Close` that tells the client what was wrong with what it sent, for a read error that the
/// client caused.
fn closing_frame(err: &Error) -> Option<CloseFrame> {
    let (code, reason) = match err {
        Error::Capacity(CapacityError::MessageTooLong { .. }) => {
            (CloseCode::Size, "message too big")
        }
        Error::Utf8(_) => (CloseCode::Invalid, "text that isn't UTF-8"),
        // The client dropped the connection, so there is no one to tell.
        Error::Protocol(ProtocolError::ResetWithoutClosingHandshake) => return None,
        Error::Protocol(_) => (CloseCode::Protocol, "protocol error"),
        _ => return None,
    };
    Some(CloseFrame {
        code,
        reason: reason.into(),
    })
}

impl WebSocket {
    /// Sends a ping when one is due, or ends the stream if the client didn't answer the last one.
    fn poll_keepalive(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Message, Error>>> {
        let Some(keepalive) = &mut self.keepalive else {
            return Poll::Pending;
        };
        loop {
            if keepalive.flushing && self.inner.poll_flush_unpin(cx).is_ready() {
                keepalive.flushing = false;
            }
            ready!(keepalive.next_ping.as_mut().poll(cx));
            if !keepalive.answered {
                self.timed_out = true;
                let e = io::Error::new(io::ErrorKind::TimedOut, "the client didn't answer a ping");
                return Poll::Ready(Some(Err(Error::Io(e))));
            }
            keepalive.answered = false;
            keepalive.next_ping = Box::pin(crate::runtime::sleep(keepalive.interval));
            if self.inner.poll_ready_unpin(cx).is_ready()
                && self
                    .inner
                    .start_send_unpin(Message::Ping(Bytes::new()))
                    .is_ok()
            {
                keepalive.flushing = true;
            }
        }
    }
}

impl Sink<Message> for WebSocket {
    type Error = Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        self.inner.poll_ready_unpin(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, msg: Message) -> Result<(), Error> {
        self.inner.start_send_unpin(msg)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        self.inner.poll_flush_unpin(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        self.inner.poll_close_unpin(cx)
    }
}

type SocketFut<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;
/// A WebSocket that a handler accepted, to run once the connection hands the socket over.
pub(crate) type SocketTask = Box<dyn for<'a> FnOnce(&'a States) -> SocketFut<'a>>;
type Callback = Box<dyn for<'a> FnOnce(WebSocket, &'a States) -> SocketFut<'a>>;

/// Where a request that asks for an upgrade keeps the WebSocket task that its handler starts, so
/// that the connection can run it: an HTTP/1.1 connection once hyper hands the connection over,
/// and an HTTP/2 connection beside its other requests, since each socket is a stream of its own.
#[derive(Clone)]
pub(crate) struct Slot {
    task: Rc<Cell<Option<SocketTask>>>,
    /// The worker's queue, which knows the worker's states.
    queue: Rc<Queue>,
}

impl Slot {
    /// Turns hyper's request into monet's. hyper puts its upgrade handle in the extensions of a
    /// request that asks for an upgrade, and only such a request gets a slot, in monet's own
    /// extensions, because the slot isn't `Send`. The slot comes back too, to take the task from
    /// once the handler has answered.
    pub(crate) fn attach(
        req: hyper::Request<Incoming>,
        states: &States,
    ) -> (Request, Option<Self>) {
        let mut req = Request::from(req);
        if req.hyper_extensions().get::<OnUpgrade>().is_none() {
            return (req, None);
        }
        // A `get` route serves WebSockets on both versions of HTTP.
        if is_http2_handshake(&req) {
            *req.method_mut() = Method::GET;
        }
        let slot = Self {
            task: Rc::default(),
            queue: Rc::clone(&states.expect::<crate::Worker>().0),
        };
        req.insert_ext(slot.clone());
        (req, Some(slot))
    }

    /// The WebSocket task that the request's handler started, if any.
    pub(crate) fn take(&self) -> Option<SocketTask> {
        self.task.take()
    }
}

/// Runs a WebSocket that a handler accepted, until its callback returns.
pub(crate) async fn run(task: SocketTask, states: &States) {
    if AssertUnwindSafe(task(states)).catch_unwind().await.is_err() {
        tracing::error!("a WebSocket task panicked");
    }
}

#[doc(hidden)]
pub struct SocketCallback {
    run: Callback,
    needs: Vec<StateMetadata>,
}

#[doc(hidden)]
pub struct NoStatesCallback;
#[doc(hidden)]
pub struct StatesCallback<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a WebSocket callback",
    label = "not a WebSocket callback",
    note = "a WebSocket callback is an async closure that takes the `WebSocket`, then up to 23 \
            states, each as `&T`, in any order: `async |socket: WebSocket, db: &Db| {{ .. }}`",
    note = "every parameter needs its type written out, the socket's too"
)]
pub trait IntoSocketCallback<M>: 'static {
    fn into_callback(self) -> SocketCallback;
}

impl<F> IntoSocketCallback<NoStatesCallback> for F
where
    F: AsyncFnOnce(WebSocket) + 'static,
{
    fn into_callback(self) -> SocketCallback {
        SocketCallback {
            run: Box::new(move |socket, _states| Box::pin(async move { self(socket).await })),
            needs: Vec::new(),
        }
    }
}

macro_rules! impl_socket_callback {
    ($($a:ident),+) => {
        impl<F, $($a),+> IntoSocketCallback<StatesCallback<($($a,)+)>> for F
        where
            F: AsyncFnOnce(WebSocket, $(&$a),+) + 'static,
            $($a: 'static,)+
        {
            fn into_callback(self) -> SocketCallback {
                SocketCallback {
                    run: Box::new(move |socket, states: &States| {
                        Box::pin(async move { self(socket, $(states.expect::<$a>()),+).await })
                    }),
                    needs: vec![$(StateMetadata::of::<$a>()),+],
                }
            }
        }
    };
}

all_states!(impl_socket_callback);

/// hyper's upgraded connection, with the `futures` I/O traits that async-tungstenite reads and
/// writes through, on either runtime.
struct Io(Upgraded);

impl futures_util::AsyncRead for Io {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let mut read = hyper::rt::ReadBuf::new(buf);
        ready!(hyper::rt::Read::poll_read(
            Pin::new(&mut self.0),
            cx,
            read.unfilled()
        ))?;
        Poll::Ready(Ok(read.filled().len()))
    }
}

impl AsyncWrite for Io {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        hyper::rt::Write::poll_write(Pin::new(&mut self.0), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        hyper::rt::Write::poll_flush(Pin::new(&mut self.0), cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        hyper::rt::Write::poll_shutdown(Pin::new(&mut self.0), cx)
    }
}

#[cfg(test)]
mod tests {
    use http::{HeaderMap, Method, StatusCode, Version};

    use crate::{Request, body::Body, request::Parts};

    fn handshake(method: Method, headers: &[(&'static str, &str)]) -> Request {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(*name, value.parse().unwrap());
        }
        let parts = Parts {
            method,
            uri: "/ws".parse().unwrap(),
            version: Version::HTTP_11,
            headers: map,
            extensions: Default::default(),
            hyper_extensions: Default::default(),
            peer_addr: None,
            tls: false,
        };
        Request::from_parts(parts, Body::empty())
    }

    const VALID: [(&str, &str); 4] = [
        ("connection", "keep-alive, Upgrade"),
        ("upgrade", "WebSocket"),
        ("sec-websocket-version", "13"),
        ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ];

    fn status(req: Request) -> StatusCode {
        req.into_websocket().err().map(|e| e.status()).unwrap()
    }

    #[test]
    fn each_broken_part_of_a_handshake_has_its_own_status() {
        assert_eq!(
            status(handshake(Method::POST, &VALID)),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            status(handshake(Method::GET, &VALID[1..])),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            status(handshake(Method::GET, &[VALID[0], VALID[2], VALID[3]])),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            status(handshake(
                Method::GET,
                &[VALID[0], VALID[1], ("sec-websocket-version", "8"), VALID[3]]
            )),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            status(handshake(Method::GET, &VALID[..3])),
            StatusCode::BAD_REQUEST
        );
    }

    /// A handshake over HTTP/2, as the worker hands it to the router: a GET with the protocol.
    #[cfg(feature = "http2")]
    fn http2_handshake(protocol: Option<&'static str>, version: Option<&str>) -> Request {
        let mut req = handshake(Method::GET, &[]);
        *req.version_mut() = Version::HTTP_2;
        if let Some(version) = version {
            req.headers_mut()
                .insert("sec-websocket-version", version.parse().unwrap());
        }
        if let Some(protocol) = protocol {
            req.hyper_extensions_mut()
                .insert(hyper::ext::Protocol::from_static(protocol));
        }
        req
    }

    #[cfg(feature = "http2")]
    #[test]
    fn a_handshake_over_http2_needs_the_websocket_protocol_and_version_13_but_no_key() {
        // It passes the checks, and only lacks hyper's upgrade handle, which a test can't make.
        assert_eq!(
            status(http2_handshake(Some("websocket"), Some("13"))),
            StatusCode::UPGRADE_REQUIRED
        );
        assert_eq!(
            status(http2_handshake(Some("websocket"), Some("8"))),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            status(http2_handshake(Some("websocket"), None)),
            StatusCode::BAD_REQUEST
        );
        // Without the protocol, it is a plain GET, which lacks the headers of HTTP/1.1's handshake.
        assert_eq!(
            status(http2_handshake(None, Some("13"))),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn a_valid_handshake_without_hypers_upgrade_handle_needs_an_upgradable_connection() {
        assert_eq!(
            status(handshake(Method::GET, &VALID)),
            StatusCode::UPGRADE_REQUIRED
        );
    }

    #[test]
    fn an_upgrade_error_found_in_an_error_chain_keeps_its_headers() {
        let err = handshake(Method::GET, &VALID)
            .into_websocket()
            .err()
            .unwrap();
        let err: Box<dyn std::error::Error + Send + Sync> = err.into();
        let resp = crate::find_rejection(&*err).unwrap();
        assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);
        assert_eq!(resp.headers()["sec-websocket-version"], "13");
        assert_eq!(resp.headers()["upgrade"], "websocket");
    }
}
