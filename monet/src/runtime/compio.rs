use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

use compio::{
    io::{compat::AsyncStream, util::Splittable},
    net::TcpStream,
};
use futures::{AsyncBufRead, future::LocalBoxFuture};
use send_wrapper::SendWrapper;
use tracing::debug;

use super::Protocol;
use crate::acceptor::Stream;

pub fn block_on<F: Future>(future: F) -> F::Output {
    // Without `coop_taskrun`, the kernel interrupts the worker to finish each completed operation,
    // and each interrupt costs a switch into the kernel. With it, that work waits for the worker's
    // next `io_uring_enter`. Linux before 5.19 refuses the flag, so the default ring is the fallback.
    let mut proactor = compio::driver::ProactorBuilder::new();
    proactor.coop_taskrun(true).taskrun_flag(true);
    #[cfg(feature = "__compio_epoll")]
    proactor.driver_type(compio::driver::DriverType::Poll);
    // The buffers that the worker's connections receive into once data arrives: 1 MiB per
    // worker. The ring hands them out in turn, so a small pool stays in the CPU cache.
    proactor
        .buffer_pool_size(std::num::NonZero::new(128).expect(crate::NEVER_FAIL))
        .buffer_pool_buffer_len(READ_LEN);
    compio::runtime::Runtime::builder()
        .with_proactor(proactor)
        .build()
        .or_else(|_| compio::runtime::Runtime::new())
        .expect("should create a compio runtime")
        .block_on(future)
}

/// A plain stream, with compio's read buffer, which hyper reads from without zeroing its own.
type Plain<S> = HyperStream<Pin<Box<AsyncStream<S>>>>;
type Tcp = HyperStream<DirectTcp>;
#[cfg(unix)]
type Unix = Plain<compio::net::UnixStream>;
#[cfg(not(unix))]
type Unix = Tcp;
type Tls = HyperStream<compio::tls::TlsStream<TcpStream>>;

pub type Connection = super::Transport<Tcp, Unix, Tls>;

/// Moves an accepted stream onto the runtime, after its TLS handshake if it has one.
pub async fn connection(stream: Stream) -> io::Result<(Connection, Protocol)> {
    match stream {
        Stream::Tcp(stream) => {
            let io = TcpStream::from_std(stream).map(DirectTcp::new)?;
            let io = HyperStream(SendWrapper::new(io));
            Ok((super::Transport::Tcp(io), Protocol::Http1))
        }
        #[cfg(unix)]
        Stream::Unix(stream) => {
            let io = compio::net::UnixStream::from_std(stream).map(HyperStream::plain)?;
            Ok((super::Transport::Unix(io), Protocol::Http1))
        }
        #[cfg(feature = "tls")]
        Stream::Tls(stream, config) => {
            let stream = TcpStream::from_std(stream)?;
            let stream = compio::tls::TlsAcceptor::from(config)
                .accept(stream)
                .await?;
            let protocol = Protocol::negotiated(stream.negotiated_alpn().as_deref());
            let io = HyperStream(SendWrapper::new(stream));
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

/// A compio stream, with hyper's I/O traits. hyper asks for `Send`, and a connection never leaves
/// the worker that serves it.
#[derive(Debug)]
pub struct HyperStream<T>(SendWrapper<T>);

impl<S: Splittable> Plain<S> {
    fn plain(stream: S) -> Self {
        Self(SendWrapper::new(Box::pin(AsyncStream::new(stream))))
    }
}

/// The size of the worker's pool buffers, and of a private buffer when the pool is empty.
const READ_LEN: usize = 8 * 1024;

/// Received bytes: in a buffer from the worker's pool, or in a private one when the pool was empty.
enum Chunk {
    Pool(compio::driver::BufferRef),
    Own(Vec<u8>),
}

impl std::ops::Deref for Chunk {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Pool(buf) => buf,
            Self::Own(buf) => buf,
        }
    }
}

/// A TCP stream that hyper reads and writes through compio's own operations, without compio's
/// compat layer. A waiting receive takes a buffer from the worker's pool only once data arrives,
/// and a send's buffer is dropped once it is sent, so an idle connection holds no buffer.
pub struct DirectTcp {
    socket: std::rc::Rc<TcpStream>,
    /// Received bytes that hyper hasn't taken yet, and how many it has taken.
    received: Option<(Chunk, usize)>,
    reading: Option<LocalBoxFuture<'static, io::Result<Option<Chunk>>>>,
    /// Bytes waiting to be sent. Empty while `writing` owns them.
    write_buf: Vec<u8>,
    writing: Option<LocalBoxFuture<'static, compio::BufResult<(), Vec<u8>>>>,
    closing: Option<LocalBoxFuture<'static, io::Result<()>>>,
}

impl std::fmt::Debug for DirectTcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectTcp")
            .field("socket", &self.socket)
            .finish()
    }
}

impl DirectTcp {
    fn new(stream: TcpStream) -> Self {
        Self {
            socket: std::rc::Rc::new(stream),
            received: None,
            reading: None,
            write_buf: Vec::new(),
            writing: None,
            closing: None,
        }
    }

    /// Waits for the send in flight, if any, and drops its buffer.
    fn poll_sent(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(op) = &mut self.writing {
            let compio::BufResult(res, _) = ready!(op.as_mut().poll(cx));
            self.writing = None;
            res?;
        }
        Poll::Ready(Ok(()))
    }

    fn start_send(&mut self) {
        if self.write_buf.is_empty() {
            return;
        }
        let buf = std::mem::take(&mut self.write_buf);
        let socket = std::rc::Rc::clone(&self.socket);
        self.writing = Some(Box::pin(async move {
            compio::io::AsyncWriteExt::write_all(&mut &*socket, buf).await
        }));
    }
}

/// Receives into a buffer from the worker's pool. When the pool is empty, the data stays in the
/// socket, so a retry would fail at once: this read takes a private buffer instead.
async fn receive(socket: std::rc::Rc<TcpStream>) -> io::Result<Option<Chunk>> {
    use compio::io::AsyncReadManaged;
    match (&*socket).read_managed(READ_LEN).await {
        Ok(buf) => Ok(buf.filter(|buf| !buf.is_empty()).map(Chunk::Pool)),
        // compio reports ENOBUFS, an empty pool, as `ResourceBusy`.
        Err(e) if e.kind() == io::ErrorKind::ResourceBusy => {
            debug!("the receive buffer pool is empty, this read will use a private buffer instead");
            let buf = Vec::with_capacity(READ_LEN);
            let compio::BufResult(res, buf) = compio::io::AsyncRead::read(&mut &*socket, buf).await;
            Ok((res? > 0).then_some(Chunk::Own(buf)))
        }
        Err(e) => Err(e),
    }
}

impl hyper::rt::Read for HyperStream<DirectTcp> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self.0;
        loop {
            if let Some((data, taken)) = &mut this.received {
                let len = (data.len() - *taken).min(buf.remaining());
                // Copied into hyper's buffer, which needs no zeroing first.
                buf.put_slice(&data[*taken..*taken + len]);
                *taken += len;
                if *taken == data.len() {
                    this.received = None;
                }
                return Poll::Ready(Ok(()));
            }
            let op = this
                .reading
                .get_or_insert_with(|| Box::pin(receive(std::rc::Rc::clone(&this.socket))));
            let chunk = ready!(op.as_mut().poll(cx));
            this.reading = None;
            match chunk? {
                Some(chunk) => this.received = Some((chunk, 0)),
                // The end of the stream, which hyper sees as an empty read.
                None => return Poll::Ready(Ok(())),
            }
        }
    }
}

impl hyper::rt::Write for HyperStream<DirectTcp> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_write_vectored(cx, &[io::IoSlice::new(buf)])
    }

    /// Copies the slices into the write buffer and starts sending it, once the last send is done.
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self.0;
        ready!(this.poll_sent(cx))?;
        this.write_buf
            .reserve_exact(bufs.iter().map(|buf| buf.len()).sum());
        let mut len = 0;
        for buf in bufs {
            this.write_buf.extend_from_slice(buf);
            len += buf.len();
        }
        this.start_send();
        Poll::Ready(Ok(len))
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.poll_sent(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self.0;
        ready!(this.poll_sent(cx))?;
        let socket = std::rc::Rc::clone(&this.socket);
        let closing = this.closing.get_or_insert_with(|| {
            Box::pin(async move { compio::io::AsyncWrite::shutdown(&mut &*socket).await })
        });
        closing.as_mut().poll(cx)
    }
}

impl<S: Splittable + 'static> hyper::rt::Read for Plain<S>
where
    S::ReadHalf: compio::io::AsyncRead + Unpin,
{
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let stream = &mut *self.0;
        let data = ready!(stream.as_mut().poll_fill_buf(cx))?;
        let len = data.len().min(buf.remaining());
        // No zeroing, unlike the TLS read below, which zeroes up to 16 KiB for each read.
        buf.put_slice(&data[..len]);
        stream.as_mut().consume(len);
        Poll::Ready(Ok(()))
    }
}

/// Dataflow:
/// kernel ──> io_uring──> compio buffer ──read_tls──> rustls input buffer
///     ──decrypt──> rustls plaintext queue ──reader().read──> hyper's buffer
impl<S: Splittable + 'static> hyper::rt::Read for HyperStream<compio::tls::TlsStream<S>>
where
    S::ReadHalf: compio::io::AsyncRead + Unpin,
    S::WriteHalf: compio::io::AsyncWrite + Unpin,
{
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        // rustls reads into initialized memory only. One read fills at most a TLS record of
        // 16 KiB, so we zero only that much, instead of hyper's whole spare buffer.
        let len = buf.remaining().min(16 * 1024);
        let spare = buf.initialize_unfilled_to(len);
        let bytes_read = ready!(futures::AsyncRead::poll_read(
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

impl<T: futures::AsyncWrite + Unpin> hyper::rt::Write for HyperStream<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.0).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.0).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.0).poll_close(cx)
    }
}
