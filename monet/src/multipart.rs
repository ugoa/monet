#![doc = include_str!("docs/multipart.md")]

use std::marker::PhantomData;

use bytes::Bytes;
use http::{HeaderMap, header};
use http_body::Body as _;
use http_body_util::BodyDataStream;
use multer::{Constraints, SizeLimit};
use send_wrapper::SendWrapper;

use crate::{
    NEVER_FAIL, Request,
    middleware::body_limit::{BodyLimit, DEFAULT_BODY_LIMIT},
};

mod form;

pub use self::form::{MultipartForm, UploadedFile};
pub use crate::error::MultipartError;

#[derive(Debug)]
pub struct Multipart(multer::Multipart<'static>);

#[derive(Debug)]
pub struct Field<'a> {
    // `None` only after `take` moved the field out, which also consumes `self`.
    inner: Option<multer::Field<'static>>,
    _form: PhantomData<&'a mut Multipart>,
}

/// A field borrows its form until it's dropped, so that asking for the next field while this one
/// is alive doesn't compile. `multer` can only detect it at runtime, and would fail the request.
impl Drop for Field<'_> {
    fn drop(&mut self) {}
}

impl Request {
    pub fn into_multipart(self) -> Result<Multipart, MultipartError> {
        let boundary = self
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| multer::parse_boundary(value).ok())
            .ok_or(MultipartError::MissingContentType)?;
        let limit = self
            .ext::<BodyLimit>()
            .map_or(DEFAULT_BODY_LIMIT, |limit| limit.0) as u64;
        if self.body.size_hint().lower() > limit {
            return Err(MultipartError::TooLarge { limit });
        }
        // `multer` asks for a `Send` stream, but monet's body isn't `Send`. `SendWrapper` panics if
        // the stream is used on another thread, which can't happen on a worker.
        let stream = SendWrapper::new(BodyDataStream::new(self.body));
        let constraints = Constraints::new().size_limit(SizeLimit::new().whole_stream(limit));
        Ok(Multipart(multer::Multipart::with_constraints(
            stream,
            boundary,
            constraints,
        )))
    }
}

impl Multipart {
    pub async fn next_field(&mut self) -> Result<Option<Field<'_>>, MultipartError> {
        let field = self.0.next_field().await.map_err(MultipartError::from)?;
        Ok(field.map(|inner| Field {
            inner: Some(inner),
            _form: PhantomData,
        }))
    }
}

impl Field<'_> {
    fn inner(&self) -> &multer::Field<'static> {
        self.inner.as_ref().expect(NEVER_FAIL)
    }

    fn take(mut self) -> multer::Field<'static> {
        self.inner.take().expect(NEVER_FAIL)
    }

    pub fn name(&self) -> Option<&str> {
        self.inner().name()
    }

    pub fn file_name(&self) -> Option<&str> {
        self.inner().file_name()
    }

    pub fn content_type(&self) -> Option<&str> {
        self.inner().content_type().map(AsRef::as_ref)
    }

    pub fn headers(&self) -> &HeaderMap {
        self.inner().headers()
    }

    pub async fn bytes(self) -> Result<Bytes, MultipartError> {
        Ok(self.take().bytes().await?)
    }

    pub async fn text(self) -> Result<String, MultipartError> {
        Ok(self.take().text().await?)
    }

    /// The next chunk of the field, or `None` at its end.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, MultipartError> {
        Ok(self.inner.as_mut().expect(NEVER_FAIL).chunk().await?)
    }
}
