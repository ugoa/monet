use std::{future::Future, io, net::SocketAddr};

use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, TcpStream};
use tracing::error;

pub fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("should create a tokio runtime")
        .block_on(future)
}

pub struct Listener(TcpListener);

impl Listener {
    pub fn from_std(listener: std::net::TcpListener) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        TcpListener::from_std(listener).map(Self)
    }

    /// The next connection, ready for hyper. Errors are logged and the accept is retried.
    pub async fn accept(&self) -> TokioIo<TcpStream> {
        loop {
            match self.0.accept().await {
                Ok((stream, _)) => return TokioIo::new(stream),
                Err(e) => error!("accept error: {e}"),
            }
        }
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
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
