use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

use compio::{
    io::{AsyncRead, AsyncWrite, util::Splittable},
    net::TcpStream,
    tls::MaybeTlsStream,
};
use futures_util::future::LocalBoxFuture;
use send_wrapper::SendWrapper;

use super::Protocol;
use crate::acceptor::Stream;

pub fn block_on<F: Future>(future: F) -> F::Output {
    // Without `coop_taskrun`, io_uring interrupts the worker to finish each completed operation,
    // forcing worker to switch between userspace/kernel, flush pipeline and CPU cache, which
    // occupies a major CPU time. With it, that work waits for the worker's next `io_uring_enter`.
    // Linux before 5.19 refuses the flag, so the default ring is the fallback.
    let mut proactor = compio::driver::ProactorBuilder::new();
    proactor.coop_taskrun(true).taskrun_flag(true);
    compio::runtime::Runtime::builder()
        .with_proactor(proactor)
        .build()
        .or_else(|_| compio::runtime::Runtime::new())
        .expect("should create a compio runtime")
        .block_on(future)
}

type Tcp = HyperStream<TcpStream>;
#[cfg(unix)]
type Unix = HyperStream<compio::net::UnixStream>;
#[cfg(not(unix))]
type Unix = Tcp;

/// A TLS connection is a `HyperStream` too, which holds a plain or a TLS stream.
pub type Connection = super::Transport<Tcp, Unix, Tcp>;

/// Moves an accepted stream onto the runtime, after its TLS handshake if it has one.
pub async fn connection(stream: Stream) -> io::Result<(Connection, Protocol)> {
    match stream {
        Stream::Tcp(stream) => {
            let io = TcpStream::from_std(stream).map(HyperStream::new_plain)?;
            Ok((super::Transport::Tcp(io), Protocol::Http1))
        }
        #[cfg(unix)]
        Stream::Unix(stream) => {
            let io = compio::net::UnixStream::from_std(stream).map(HyperStream::new_plain)?;
            Ok((super::Transport::Unix(io), Protocol::Http1))
        }
        #[cfg(feature = "tls")]
        Stream::Tls(stream, config) => {
            let stream = TcpStream::from_std(stream)?;
            let stream = compio::tls::TlsAcceptor::from(config)
                .accept(stream)
                .await?;
            let protocol = Protocol::negotiated(stream.negotiated_alpn().as_deref());
            let io = HyperStream(SendWrapper::new(MaybeTlsStream::new_tls(stream)));
            Ok((super::Transport::Tls(io), protocol))
        }
    }
}

pub async fn sleep(duration: std::time::Duration) {
    compio::time::sleep(duration).await
}

/// The timer that hyper's connections use for their timeouts.
pub fn timer() -> Timer {
    Timer
}

/// hyper's timer on compio's timers. hyper asks for sleeps that are `Send + Sync`, and compio's
/// are neither, but a connection and its sleeps never leave the worker that serves it.
#[derive(Clone, Copy, Debug)]
pub struct Timer;

impl hyper::rt::Timer for Timer {
    fn sleep(&self, duration: std::time::Duration) -> Pin<Box<dyn hyper::rt::Sleep>> {
        Box::pin(Sleep(SendWrapper::new(Box::pin(compio::time::sleep(
            duration,
        )))))
    }

    fn sleep_until(&self, deadline: std::time::Instant) -> Pin<Box<dyn hyper::rt::Sleep>> {
        Box::pin(Sleep(SendWrapper::new(Box::pin(
            compio::time::sleep_until(deadline),
        ))))
    }
}

struct Sleep(SendWrapper<LocalBoxFuture<'static, ()>>);

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.0.as_mut().poll(cx)
    }
}

impl hyper::rt::Sleep for Sleep {}

#[cfg(unix)]
pub async fn signal(signum: i32) -> io::Result<()> {
    compio::signal::unix::signal(signum).await
}

pub mod fs {
    use std::{io, path::PathBuf};

    pub use compio::fs::Metadata;
    use compio::io::AsyncReadAt;

    /// A file that is read at a position, with compio's own file I/O.
    pub struct File(compio::fs::File);

    impl File {
        pub async fn open(path: PathBuf) -> io::Result<Self> {
            compio::fs::File::open(path).await.map(Self)
        }

        pub async fn metadata(&self) -> io::Result<Metadata> {
            self.0.metadata().await
        }

        /// Reads into the spare capacity of `buf`, starting at `pos` in the file.
        pub async fn read_at(&self, buf: Vec<u8>, pos: u64) -> (io::Result<usize>, Vec<u8>) {
            self.0.read_at(buf, pos).await.into()
        }
    }

    pub async fn metadata(path: PathBuf) -> io::Result<Metadata> {
        compio::fs::metadata(path).await
    }
}

#[derive(Debug)]
pub struct HyperStream<S: Splittable>(SendWrapper<MaybeTlsStream<S>>);

impl<S: Splittable> HyperStream<S> {
    pub fn new_plain(s: S) -> Self {
        Self(SendWrapper::new(MaybeTlsStream::new_plain(s)))
    }
}

impl<S: Splittable + 'static> hyper::rt::Read for HyperStream<S>
where
    S::ReadHalf: AsyncRead + Unpin,
    S::WriteHalf: AsyncWrite + Unpin,
{
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        // One read fills at most 8 KiB (compio's plain stream buffer) or 16 KiB (a TLS record), so
        // we zero only that much, instead of hyper's whole spare buffer.
        let len = buf.remaining().min(16 * 1024);
        let spare = buf.initialize_unfilled_to(len);
        let bytes_read = ready!(futures_util::AsyncRead::poll_read(
            Pin::new(&mut *self.0),
            cx,
            spare
        ))?;
        // `advance` tells hyper that the next `bytes_read` bytes of its buffer hold data. hyper
        // then reads them without a check, and it is undefined behavior to read memory that was
        // never written.
        //
        // SAFETY: `initialize_unfilled_to` wrote zeros to the next `len` bytes, and `poll_read` put
        // the data over the first `bytes_read` of them. `bytes_read` is at most `len`, because a
        // read can't return more bytes than fit in the slice that it got. So all of these bytes
        // were written.
        unsafe { buf.advance(bytes_read) };
        Poll::Ready(Ok(()))
    }
}

impl<S: Splittable + 'static> futures_util::AsyncRead for HyperStream<S>
where
    S::ReadHalf: AsyncRead + Unpin,
    S::WriteHalf: AsyncWrite + Unpin,
{
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        futures_util::AsyncRead::poll_read(Pin::new(&mut *self.0), cx, buf)
    }

    fn poll_read_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &mut [io::IoSliceMut<'_>],
    ) -> Poll<io::Result<usize>> {
        futures_util::AsyncRead::poll_read_vectored(Pin::new(&mut *self.0), cx, bufs)
    }
}

impl<S: Splittable + 'static> hyper::rt::Write for HyperStream<S>
where
    S::ReadHalf: AsyncRead + Unpin,
    S::WriteHalf: AsyncWrite + Unpin,
{
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        futures_util::AsyncWrite::poll_write(Pin::new(&mut *self.0), cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        futures_util::AsyncWrite::poll_write_vectored(Pin::new(&mut *self.0), cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        futures_util::AsyncWrite::poll_flush(Pin::new(&mut *self.0), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        futures_util::AsyncWrite::poll_close(Pin::new(&mut *self.0), cx)
    }
}

impl<S: Splittable + 'static> futures_util::AsyncWrite for HyperStream<S>
where
    S::ReadHalf: AsyncRead + Unpin,
    S::WriteHalf: AsyncWrite + Unpin,
{
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        futures_util::AsyncWrite::poll_write(Pin::new(&mut *self.0), cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        futures_util::AsyncWrite::poll_write_vectored(Pin::new(&mut *self.0), cx, bufs)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        futures_util::AsyncWrite::poll_flush(Pin::new(&mut *self.0), cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        futures_util::AsyncWrite::poll_close(Pin::new(&mut *self.0), cx)
    }
}
