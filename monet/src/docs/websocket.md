WebSockets: a connection that stays open, where the client and the server can both send messages
at any time. It needs the `websocket` feature.

In the browser, `new WebSocket("ws://localhost:3000/echo")` opens the connection. On the server, a
handler checks the handshake with [`Request::into_websocket`](crate::Request::into_websocket), and
answers with the response that [`WebSocketUpgrade::on_upgrade`] returns. Once that response is
sent, the callback runs with the open [`WebSocket`]:

```rust,no_run
use monet::{
    Request, Response,
    response::Result,
    websocket::{Message, WebSocket},
};

async fn echo(req: Request) -> Result<Response> {
    Ok(req.into_websocket()?.on_upgrade(async |mut socket: WebSocket| {
        while let Some(Ok(msg)) = socket.recv().await {
            if let Message::Text(_) | Message::Binary(_) = msg {
                if socket.send(msg).await.is_err() {
                    break;
                }
            }
        }
    }))
}
```

The callback runs on the worker that served the request, and it can take the worker's states as
references after the socket, just like a handler does:

```rust,no_run
use std::cell::Cell;

use monet::{Request, Response, response::Result, websocket::WebSocket};

struct Online(Cell<u32>);

async fn chat(req: Request) -> Result<Response> {
    Ok(req.into_websocket()?.on_upgrade(async |mut socket: WebSocket, online: &Online| {
        online.0.set(online.0.get() + 1);
        while let Some(Ok(_msg)) = socket.recv().await {}
        online.0.set(online.0.get() - 1);
    }))
}
```

# Options

[`WebSocketUpgrade`] lets the handler pick a subprotocol from the ones the client offers, limit the
size of a message, and send pings at an interval to find clients that went away without closing. Once the server
starts a graceful stop, [`WebSocket::shutdown_triggered`] resolves, and the callback can say goodbye
and end the socket with [`WebSocket::close`].

# Security

Browsers let any website open a WebSocket to any server, and they send along the user's cookies.
A socket that relies on cookies should therefore check which site the page came from, with
[`WebSocketUpgrade::allowed_origins`]:

```rust,no_run
use monet::{Request, Response, response::Result, websocket::WebSocket};

async fn live(req: Request) -> Result<Response> {
    let upgrade = req.into_websocket()?.allowed_origins(["https://app.example.com"])?;
    Ok(upgrade.on_upgrade(async |_socket: WebSocket| {}))
}
```

# HTTP/2

With the `http2` feature, a client may also open a WebSocket over HTTP/2 (RFC 8441), with a
`CONNECT` request that monet routes as a `GET`. The socket is then one stream of the connection,
which keeps serving other requests next to it.

The message types come from [tungstenite](https://docs.rs/tungstenite), and this module re-exports
the ones a handler needs, such as [`Message`] and [`CloseFrame`].
