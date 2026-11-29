use std::{
    future::IntoFuture,
    io,
    pin::Pin,
    task::{Context, Poll},
};

#[cfg(not(any(feature = "tokio-rt", feature = "compio-rt")))]
compile_error!("monet needs a runtime: enable the `tokio-rt` (default) or the `compio-rt` feature");

#[cfg(feature = "compio-rt")]
mod compio;
#[cfg(feature = "compio-rt")]
use self::compio as imp;

#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
mod tokio;
#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
use self::tokio as imp;

pub(crate) use imp::{Connection, connection, fs, sleep, timer};

/// The HTTP version that a connection speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Http1,
    /// A TLS connection whose client picked `h2` during the handshake, or a plain one that opened
    /// with HTTP/2's preface.
    #[cfg(feature = "http2")]
    Http2,
}

impl Protocol {
    /// The version for the protocol that a TLS handshake negotiated, if any.
    #[cfg(feature = "tls")]
    fn negotiated(alpn: Option<&[u8]>) -> Self {
        match alpn {
            Some(b"h2") => Self::Http2,
            _ => Self::Http1,
        }
    }
}

/// The transport that a connection runs over, a TCP or a Unix socket, or TLS over TCP, so that
/// a worker serves all of them as one type. A runtime fills in the TCP type for a transport that
/// isn't available, which is then never built.
#[cfg_attr(not(all(unix, feature = "tls")), allow(dead_code))]
pub(crate) enum Transport<T, U, V> {
    Tcp(T),
    Unix(U),
    Tls(V),
}

impl<T, U, V> hyper::rt::Read for Transport<T, U, V>
where
    T: hyper::rt::Read + Unpin,
    U: hyper::rt::Read + Unpin,
    V: hyper::rt::Read + Unpin,
{
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_read(cx, buf),
            Self::Unix(io) => Pin::new(io).poll_read(cx, buf),
            Self::Tls(io) => Pin::new(io).poll_read(cx, buf),
        }
    }
}

impl<T, U, V> hyper::rt::Write for Transport<T, U, V>
where
    T: hyper::rt::Write + Unpin,
    U: hyper::rt::Write + Unpin,
    V: hyper::rt::Write + Unpin,
{
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_write(cx, buf),
            Self::Unix(io) => Pin::new(io).poll_write(cx, buf),
            Self::Tls(io) => Pin::new(io).poll_write(cx, buf),
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_write_vectored(cx, bufs),
            Self::Unix(io) => Pin::new(io).poll_write_vectored(cx, bufs),
            Self::Tls(io) => Pin::new(io).poll_write_vectored(cx, bufs),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Tcp(io) => io.is_write_vectored(),
            Self::Unix(io) => io.is_write_vectored(),
            Self::Tls(io) => io.is_write_vectored(),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_flush(cx),
            Self::Unix(io) => Pin::new(io).poll_flush(cx),
            Self::Tls(io) => Pin::new(io).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_shutdown(cx),
            Self::Unix(io) => Pin::new(io).poll_shutdown(cx),
            Self::Tls(io) => Pin::new(io).poll_shutdown(cx),
        }
    }
}

/// Runs `future` to its end on a new runtime of the kind that monet uses, on this thread. It takes
/// anything that can be awaited, such as a [`TestRequest`](crate::test::TestRequest).
pub fn block_on<F: IntoFuture>(future: F) -> F::Output {
    imp::block_on(future.into_future())
}

/// Resolves when the process next receives the Unix signal `signum`, such as `libc::SIGHUP`, on
/// either runtime. It fails for a signal that can't be caught, such as `SIGKILL`.
///
/// Call it inside monet's runtime: in a handler, a job, or a
/// [`shutdown_signal`](crate::Server::shutdown_signal) trigger. The signal is caught from the
/// first call on, so a signal that arrives before then keeps its default action, which for most
/// signals ends the process.
#[cfg(unix)]
pub async fn signal(signum: i32) -> std::io::Result<()> {
    imp::signal(signum).await
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "compio-rt")]
    #[test]
    fn compio_is_picked_whenever_compio_rt_is_on() {
        super::block_on(async {
            assert!(::compio::runtime::Runtime::try_with_current(|_| ()).is_ok());
            #[cfg(feature = "tokio-rt")]
            assert!(::tokio::runtime::Handle::try_current().is_err());
        });
    }

    #[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
    #[test]
    fn tokio_is_picked_when_only_tokio_rt_is_on() {
        super::block_on(async { assert!(::tokio::runtime::Handle::try_current().is_ok()) });
    }
}
