use std::{
    pin::Pin,
    task::{Context, Poll},
};

use bytes::Bytes;
use futures_util::{TryStream, TryStreamExt};
use http_body::Frame;
use http_body_util::{BodyExt, StreamBody};

use crate::error::{BodyError, BoxError};

// Bodies don't need to be `Send`: each connection is served on the worker thread that accepted
// it, so a body never moves to another thread.
type BoxBody = Pin<Box<dyn http_body::Body<Data = Bytes, Error = BodyError>>>;

#[must_use]
pub struct Body(BoxBody);

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Body").finish_non_exhaustive()
    }
}

impl Body {
    pub fn new<B>(body: B) -> Self
    where
        B: http_body::Body<Data = Bytes> + 'static,
        B::Error: Into<BoxError>,
    {
        try_downcast(body).unwrap_or_else(|body| Self(boxed(body)))
    }

    pub fn empty() -> Self {
        Self::new(http_body_util::Empty::new())
    }

    /// A body that sends each chunk of `stream` as it comes, such as the lines of a long report or
    /// the bytes of a file. The stream needn't be `Send`. An error ends the response early, and
    /// the client sees the connection close before the body is complete.
    ///
    /// A response that streams for long keeps a graceful stop waiting until the shutdown timeout,
    /// like any other unfinished response.
    pub fn from_stream<S>(stream: S) -> Self
    where
        S: TryStream + 'static,
        S::Ok: Into<Bytes>,
        S::Error: Into<BoxError>,
    {
        Self::new(StreamBody::new(
            stream.map_ok(|chunk| Frame::data(chunk.into())),
        ))
    }
}

/// A body of these bytes, sent whole.
impl From<Bytes> for Body {
    fn from(bytes: Bytes) -> Self {
        Self::new(http_body_util::Full::new(bytes))
    }
}

impl From<Vec<u8>> for Body {
    fn from(bytes: Vec<u8>) -> Self {
        Bytes::from(bytes).into()
    }
}

impl From<&'static [u8]> for Body {
    fn from(bytes: &'static [u8]) -> Self {
        Bytes::from_static(bytes).into()
    }
}

impl From<String> for Body {
    fn from(text: String) -> Self {
        Bytes::from(text).into()
    }
}

impl From<&'static str> for Body {
    fn from(text: &'static str) -> Self {
        Bytes::from_static(text.as_bytes()).into()
    }
}

fn boxed<B>(body: B) -> BoxBody
where
    B: http_body::Body<Data = Bytes> + 'static,
    B::Error: Into<BoxError>,
{
    try_downcast(body).unwrap_or_else(|body| Box::pin(body.map_err(BodyError::new)))
}

pub(crate) fn try_downcast<T, K>(k: K) -> Result<T, K>
where
    T: 'static,
    K: 'static,
{
    let mut k = Some(k);
    if let Some(k) = <dyn std::any::Any>::downcast_mut::<Option<T>>(&mut k) {
        Ok(k.take().unwrap())
    } else {
        Err(k.unwrap())
    }
}

impl http_body::Body for Body {
    type Data = Bytes;
    type Error = BodyError;

    #[inline]
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        self.0.as_mut().poll_frame(cx)
    }

    #[inline]
    fn size_hint(&self) -> http_body::SizeHint {
        self.0.size_hint()
    }

    #[inline]
    fn is_end_stream(&self) -> bool {
        self.0.is_end_stream()
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use bytes::Bytes;
    use futures_util::stream;
    use http_body_util::BodyExt;

    use super::Body;
    use crate::runtime;

    #[test]
    fn a_stream_body_sends_each_chunk_and_ends_early_on_an_error() {
        let chunks = stream::iter([Ok::<_, io::Error>("one, "), Ok("two")]);
        let body = runtime::block_on(Body::from_stream(chunks).collect()).unwrap();
        assert_eq!(body.to_bytes(), "one, two");

        let chunks = stream::iter([
            Ok(Bytes::from_static(b"partial")),
            Err(io::Error::other("the disk failed")),
        ]);
        let mut body = Body::from_stream(chunks);
        runtime::block_on(async {
            let first = body.frame().await.unwrap().unwrap();
            assert_eq!(first.into_data().unwrap(), "partial");
            let err = body.frame().await.unwrap().unwrap_err();
            assert!(err.to_string().contains("the disk failed"), "{err}");
        });
    }
}
