use std::{future::Future, io};

use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

pub fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("should create a tokio runtime")
        .block_on(future)
}

/// Registers an accepted connection with this worker's runtime.
pub fn connection(stream: std::net::TcpStream) -> io::Result<TokioIo<TcpStream>> {
    stream.set_nonblocking(true)?;
    TcpStream::from_std(stream).map(TokioIo::new)
}

/// Waits for `duration` on this worker's runtime.
pub async fn sleep(duration: std::time::Duration) {
    tokio::time::sleep(duration).await
}

pub mod fs {
    pub use std::fs::Metadata;
    use std::{io, path::Path};

    use tokio::io::AsyncReadExt;

    pub struct File(tokio::fs::File);

    impl File {
        pub async fn open(path: &Path) -> io::Result<Self> {
            tokio::fs::File::open(path).await.map(Self)
        }

        pub async fn metadata(&self) -> io::Result<Metadata> {
            self.0.metadata().await
        }

        pub async fn read_to_end(mut self, capacity: usize) -> io::Result<Vec<u8>> {
            let mut buffer = Vec::with_capacity(capacity);
            self.0.read_to_end(&mut buffer).await?;
            Ok(buffer)
        }
    }

    pub async fn metadata(path: &Path) -> io::Result<Metadata> {
        tokio::fs::metadata(path).await
    }
}
