use std::{future::Future, io};

use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

use crate::acceptor::Stream;

pub fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("should create a tokio runtime")
        .block_on(future)
}

#[cfg(unix)]
pub type Connection = super::Transport<TokioIo<TcpStream>, TokioIo<tokio::net::UnixStream>>;
#[cfg(not(unix))]
pub type Connection = TokioIo<TcpStream>;

pub fn connection(stream: Stream) -> io::Result<Connection> {
    match stream {
        Stream::Tcp(stream) => {
            stream.set_nonblocking(true)?;
            let io = TokioIo::new(TcpStream::from_std(stream)?);
            #[cfg(unix)]
            let io = super::Transport::Tcp(io);
            Ok(io)
        }
        #[cfg(unix)]
        Stream::Unix(stream) => {
            stream.set_nonblocking(true)?;
            let io = TokioIo::new(tokio::net::UnixStream::from_std(stream)?);
            Ok(super::Transport::Unix(io))
        }
    }
}

pub async fn sleep(duration: std::time::Duration) {
    tokio::time::sleep(duration).await
}

/// The timer that hyper's connections use for their timeouts.
pub fn timer() -> hyper_util::rt::TokioTimer {
    hyper_util::rt::TokioTimer::new()
}

#[cfg(unix)]
pub async fn signal(signum: i32) -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    signal(SignalKind::from_raw(signum))?.recv().await;
    Ok(())
}

pub mod fs {
    pub use std::fs::Metadata;
    use std::{io, path::PathBuf, sync::Arc};

    use tokio::task::spawn_blocking;

    /// A file that is read at a position, in tokio's blocking pool.
    pub struct File(Arc<std::fs::File>);

    impl File {
        pub async fn open(path: PathBuf) -> io::Result<Self> {
            let file = tokio::fs::File::open(path).await?.into_std().await;
            Ok(Self(Arc::new(file)))
        }

        pub async fn metadata(&self) -> io::Result<Metadata> {
            let file = Arc::clone(&self.0);
            spawn_blocking(move || file.metadata())
                .await
                .unwrap_or_else(|e| Err(io::Error::other(e)))
        }

        /// Reads into the spare capacity of `buf`, starting at `pos` in the file.
        pub async fn read_at(&self, mut buf: Vec<u8>, pos: u64) -> (io::Result<usize>, Vec<u8>) {
            let file = Arc::clone(&self.0);
            spawn_blocking(move || {
                let len = buf.len();
                buf.resize(buf.capacity(), 0);
                #[cfg(unix)]
                let result = std::os::unix::fs::FileExt::read_at(&*file, &mut buf[len..], pos);
                #[cfg(windows)]
                let result = std::os::windows::fs::FileExt::seek_read(&*file, &mut buf[len..], pos);
                buf.truncate(len + result.as_ref().map_or(0, |n| *n));
                (result, buf)
            })
            .await
            .unwrap_or_else(|e| (Err(io::Error::other(e)), Vec::new()))
        }
    }

    pub async fn metadata(path: PathBuf) -> io::Result<Metadata> {
        tokio::fs::metadata(path).await
    }
}
