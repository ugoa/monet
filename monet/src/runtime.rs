use std::future::Future;
#[cfg(unix)]
use std::{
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

pub(crate) use imp::{connection, fs, sleep, timer};

/// The transport that a connection runs over, a TCP or a Unix socket, so that a worker serves
/// both as one type.
#[cfg(unix)]
pub(crate) enum Transport<T, U> {
    Tcp(T),
    Unix(U),
}

#[cfg(unix)]
impl<T, U> hyper::rt::Read for Transport<T, U>
where
    T: hyper::rt::Read + Unpin,
    U: hyper::rt::Read + Unpin,
{
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_read(cx, buf),
            Self::Unix(io) => Pin::new(io).poll_read(cx, buf),
        }
    }
}

#[cfg(unix)]
impl<T, U> hyper::rt::Write for Transport<T, U>
where
    T: hyper::rt::Write + Unpin,
    U: hyper::rt::Write + Unpin,
{
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_write(cx, buf),
            Self::Unix(io) => Pin::new(io).poll_write(cx, buf),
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
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Tcp(io) => io.is_write_vectored(),
            Self::Unix(io) => io.is_write_vectored(),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_flush(cx),
            Self::Unix(io) => Pin::new(io).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(io) => Pin::new(io).poll_shutdown(cx),
            Self::Unix(io) => Pin::new(io).poll_shutdown(cx),
        }
    }
}

pub fn block_on<F: Future>(future: F) -> F::Output {
    imp::block_on(future)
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
