//! WebSockets, behind the `ws` feature.
//!
//! A handler checks the handshake with [`Request::into_websocket`], and answers with the response
//! that [`WebSocketUpgrade::on_upgrade`] returns. Once that response is sent, the connection is a
//! WebSocket, and the callback runs on the worker that served the request.
//!
//! ```no_run
//! use monet::{Request, Response, response::Result, websocket::Message};
//!
//! async fn echo(req: Request) -> Result<Response> {
//!     Ok(req.into_websocket()?.on_upgrade(async |mut socket| {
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

use std::{
    cell::Cell,
    future::Future,
    io,
    panic::AssertUnwindSafe,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, ready},
};

use async_tungstenite::{
    WebSocketStream,
    tungstenite::{handshake::derive_accept_key, protocol::Role},
};
use futures_util::{AsyncWrite, FutureExt, Sink, SinkExt, Stream, StreamExt};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use hyper::{
    body::Incoming,
    upgrade::{OnUpgrade, Upgraded},
};
use thiserror::Error as ThisError;

use crate::{
    Request,
    body::Body,
    error::reject,
    response::{IntoResponse, Response},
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
}

impl UpgradeError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::MethodNotGet => StatusCode::METHOD_NOT_ALLOWED,
            Self::NotUpgradeRequest | Self::UnsupportedVersion | Self::MissingKey => {
                StatusCode::BAD_REQUEST
            }
            Self::NotUpgradable => StatusCode::UPGRADE_REQUIRED,
        }
    }
}

impl IntoResponse for UpgradeError {
    fn into_response(self) -> Response {
        let status = self.status();
        let mut resp = reject(status, self.to_string());
        if status == StatusCode::BAD_REQUEST || status == StatusCode::UPGRADE_REQUIRED {
            let headers = resp.headers_mut();
            headers.insert(
                header::SEC_WEBSOCKET_VERSION,
                HeaderValue::from_static("13"),
            );
        }
        resp
    }
}

impl Request {
    /// Checks the request's WebSocket handshake. Call [`WebSocketUpgrade::on_upgrade`] on the
    /// result to accept it.
    pub fn into_websocket(mut self) -> Result<WebSocketUpgrade, UpgradeError> {
        if self.method() != Method::GET {
            return Err(UpgradeError::MethodNotGet);
        }
        let headers = self.headers();
        if !has_token(headers, header::CONNECTION, "upgrade")
            || !has_token(headers, header::UPGRADE, "websocket")
        {
            return Err(UpgradeError::NotUpgradeRequest);
        }
        if headers
            .get(header::SEC_WEBSOCKET_VERSION)
            .is_none_or(|version| version != "13")
        {
            return Err(UpgradeError::UnsupportedVersion);
        }
        let Some(key) = headers.get(header::SEC_WEBSOCKET_KEY) else {
            return Err(UpgradeError::MissingKey);
        };
        let accept = derive_accept_key(key.as_bytes());
        let offered = headers.get(header::SEC_WEBSOCKET_PROTOCOL).cloned();
        let on_upgrade = self.hyper_extensions_mut().remove::<OnUpgrade>();
        let (Some(on_upgrade), Some(slot)) = (on_upgrade, self.remove_ext::<Slot>()) else {
            return Err(UpgradeError::NotUpgradable);
        };
        Ok(WebSocketUpgrade {
            accept,
            offered,
            protocol: None,
            on_upgrade,
            slot,
        })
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
    accept: String,
    offered: Option<HeaderValue>,
    protocol: Option<HeaderValue>,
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

    /// Accepts the handshake. The returned `101 Switching Protocols` response must be the
    /// handler's response; once it is sent, `callback` runs with the WebSocket, on the worker that
    /// served the request. The callback needn't be `Send`.
    pub fn on_upgrade<F>(self, callback: F) -> Response
    where
        F: AsyncFnOnce(WebSocket) + 'static,
    {
        let on_upgrade = self.on_upgrade;
        let protocol = self.protocol.clone();
        self.slot.0.set(Some(Box::pin(async move {
            let upgraded = match on_upgrade.await {
                Ok(upgraded) => upgraded,
                Err(e) => {
                    tracing::debug!("a WebSocket upgrade failed: {e}");
                    return;
                }
            };
            let inner = WebSocketStream::from_raw_socket(Io(upgraded), Role::Server, None).await;
            callback(WebSocket {
                inner,
                protocol,
                closing: None,
            })
            .await;
        })));

        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        let headers = resp.headers_mut();
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        let accept = HeaderValue::try_from(self.accept).expect(crate::NEVER_FAIL);
        headers.insert(header::SEC_WEBSOCKET_ACCEPT, accept);
        if let Some(protocol) = self.protocol {
            headers.insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
        }
        resp
    }
}

/// An open WebSocket. Besides [`recv`](Self::recv) and [`send`](Self::send), it is a `Stream`
/// and a `Sink` of messages, so `StreamExt::split` gives a reader and a writer.
pub struct WebSocket {
    inner: WebSocketStream<Io>,
    protocol: Option<HeaderValue>,
    /// The client's `Close` message, held back until the reply is sent.
    closing: Option<Message>,
}

impl WebSocket {
    /// The next message, or `None` once the connection is closed. Pings are answered
    /// automatically, and still returned. When the client starts the closing handshake, the reply
    /// is sent and the connection is closed before its `Close` message is returned, so the
    /// callback may return right away.
    pub async fn recv(&mut self) -> Option<Result<Message, Error>> {
        self.next().await
    }

    pub async fn send(&mut self, msg: Message) -> Result<(), Error> {
        self.inner.send(msg).await
    }

    /// Starts the closing handshake, and waits for it to finish.
    pub async fn close(&mut self, frame: Option<CloseFrame>) -> Result<(), Error> {
        self.inner.close(frame).await
    }

    /// The subprotocol chosen during the handshake, if any.
    pub fn protocol(&self) -> Option<&HeaderValue> {
        self.protocol.as_ref()
    }
}

impl Stream for WebSocket {
    type Item = Result<Message, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.closing.is_none() {
            match ready!(self.inner.poll_next_unpin(cx)) {
                Some(Ok(msg @ Message::Close(_))) => self.closing = Some(msg),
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
        Poll::Ready(self.closing.take().map(Ok))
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

type Task = Pin<Box<dyn Future<Output = ()>>>;

/// Where a connection keeps the WebSocket task that its last request started, so that the task
/// runs on the connection's own future once hyper hands the connection over.
#[derive(Clone, Default)]
pub(crate) struct Slot(Rc<Cell<Option<Task>>>);

impl Slot {
    /// Turns hyper's request into monet's. hyper puts its upgrade handle in the extensions of a
    /// request that asks for an upgrade, and only such a request gets the slot, in monet's own
    /// extensions, because the slot isn't `Send`.
    pub(crate) fn attach(&self, req: hyper::Request<Incoming>) -> Request {
        let mut req = Request::from(req);
        if req.hyper_extensions().get::<OnUpgrade>().is_some() {
            req.insert_ext(self.clone());
        }
        req
    }

    /// Runs the WebSocket task, if a request started one.
    pub(crate) async fn run(&self) {
        if let Some(task) = self.0.take()
            && AssertUnwindSafe(task).catch_unwind().await.is_err()
        {
            tracing::error!("a WebSocket task panicked");
        }
    }
}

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

    use crate::{IntoResponse, Request, body::Body, request::Parts};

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

    #[test]
    fn a_valid_handshake_without_hypers_upgrade_handle_needs_an_upgradable_connection() {
        assert_eq!(
            status(handshake(Method::GET, &VALID)),
            StatusCode::UPGRADE_REQUIRED
        );
    }

    #[test]
    fn monet_error_keeps_the_status_and_headers_of_an_upgrade_error() {
        let err = handshake(Method::GET, &VALID)
            .into_websocket()
            .err()
            .unwrap();
        let err = crate::Error::from(err);
        assert_eq!(err.status(), StatusCode::UPGRADE_REQUIRED);
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);
        assert_eq!(resp.headers()["sec-websocket-version"], "13");
    }
}
