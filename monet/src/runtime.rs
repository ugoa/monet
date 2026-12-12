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
pub(crate) use imp::{Connection, connection, fs, sleep, timer};

#[cfg(all(feature = "tokio-rt", not(feature = "compio-rt")))]
use self::tokio as imp;

pub(crate) const RUNTIME_NAME: &str = if cfg!(feature = "compio-rt") {
    "compio"
} else {
    "tokio"
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Http1,
    #[cfg(feature = "http2")]
    Http2,
}

impl Protocol {
    #[cfg(feature = "tls")]
    fn negotiated(alpn: Option<&[u8]>) -> Self {
        match alpn {
            Some(b"h2") => Self::Http2,
            _ => Self::Http1,
        }
    }
}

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

pub fn block_on<F: IntoFuture>(future: F) -> F::Output {
    imp::block_on(future.into_future())
}

#[cfg(unix)]
pub async fn signal(signum: i32) -> std::io::Result<()> {
    imp::signal(signum).await
}
