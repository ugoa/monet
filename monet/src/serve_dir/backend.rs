//! The file system operations that [`ServeDir`](super::ServeDir) needs.
//!
//! Files are read at a position into a buffer that the caller hands over and gets back. Both
//! runtimes can do that: compio reads that way natively, and tokio does it in its blocking pool.
//! A range request then only needs a starting position, with no seek.

use std::{future::Future, io, path::PathBuf, time::SystemTime};

use crate::runtime::fs;

/// The information `ServeDir` needs about a file or directory without opening it.
pub trait Metadata: 'static {
    /// Returns `true` if this metadata refers to a directory.
    fn is_dir(&self) -> bool;

    /// Returns the last modification time, if available.
    fn modified(&self) -> io::Result<SystemTime>;

    /// Returns the size of the file in bytes.
    fn len(&self) -> u64;
}

/// An opened file.
pub trait File: 'static {
    /// The metadata type returned by this file.
    type Metadata: Metadata;

    /// Returns metadata for this opened file.
    fn metadata(&self) -> impl Future<Output = io::Result<Self::Metadata>>;

    /// Reads into the spare capacity of `buf`, starting at `pos` in the file, and returns the
    /// number of bytes read along with the buffer. Reading 0 bytes means the end of the file.
    fn read_at(&self, buf: Vec<u8>, pos: u64)
    -> impl Future<Output = (io::Result<usize>, Vec<u8>)>;
}

/// The file system that `ServeDir` serves from.
pub trait Backend: Clone + 'static {
    /// The file type returned by [`Backend::open`].
    type File: File<Metadata = Self::Metadata>;

    /// The metadata type returned by [`Backend::metadata`].
    type Metadata: Metadata;

    /// Opens the file at the given path.
    fn open(&self, path: PathBuf) -> impl Future<Output = io::Result<Self::File>>;

    /// Retrieves metadata for the given path without opening the file.
    fn metadata(&self, path: PathBuf) -> impl Future<Output = io::Result<Self::Metadata>>;
}

/// The default [`Backend`]: the local file system, through the runtime that monet runs on.
#[derive(Clone, Debug, Default)]
pub struct FsBackend;

impl Backend for FsBackend {
    type File = fs::File;
    type Metadata = fs::Metadata;

    fn open(&self, path: PathBuf) -> impl Future<Output = io::Result<fs::File>> {
        fs::File::open(path)
    }

    fn metadata(&self, path: PathBuf) -> impl Future<Output = io::Result<fs::Metadata>> {
        fs::metadata(path)
    }
}

impl File for fs::File {
    type Metadata = fs::Metadata;

    fn metadata(&self) -> impl Future<Output = io::Result<fs::Metadata>> {
        fs::File::metadata(self)
    }

    fn read_at(
        &self,
        buf: Vec<u8>,
        pos: u64,
    ) -> impl Future<Output = (io::Result<usize>, Vec<u8>)> {
        fs::File::read_at(self, buf, pos)
    }
}

impl Metadata for std::fs::Metadata {
    fn is_dir(&self) -> bool {
        self.is_dir()
    }

    fn modified(&self) -> io::Result<SystemTime> {
        self.modified()
    }

    fn len(&self) -> u64 {
        self.len()
    }
}

#[cfg(feature = "compio-rt")]
impl Metadata for compio::fs::Metadata {
    fn is_dir(&self) -> bool {
        self.is_dir()
    }

    fn modified(&self) -> io::Result<SystemTime> {
        self.modified()
    }

    fn len(&self) -> u64 {
        self.len()
    }
}
