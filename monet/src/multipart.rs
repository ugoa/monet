//! Forms sent as `multipart/form-data`, which browsers use for forms that upload files.
//!
//! ```
//! use monet::{Request, response::Result};
//!
//! async fn upload(req: Request) -> Result<String> {
//!     let mut form = req.into_multipart()?;
//!     let mut report = Vec::new();
//!     while let Some(field) = form.next_field().await? {
//!         let name = field.name().unwrap_or("").to_string();
//!         match field.file_name() {
//!             Some(file) => {
//!                 let file = file.to_string();
//!                 let size = field.bytes().await?.len();
//!                 report.push(format!("{name}: {file}, {size} bytes"));
//!             }
//!             None => report.push(format!("{name} = {}", field.text().await?)),
//!         }
//!     }
//!     Ok(report.join("\n"))
//! }
//! ```

use std::marker::PhantomData;

use bytes::Bytes;
use http::{HeaderMap, header};
use http_body::Body as _;
use http_body_util::BodyDataStream;
use multer::{Constraints, SizeLimit};
use send_wrapper::SendWrapper;

use crate::{
    NEVER_FAIL, Request,
    error::MultipartError,
    middleware::body_limit::{BodyLimit, DEFAULT_BODY_LIMIT},
};

/// The fields of a `multipart/form-data` body, read one at a time, in the order the client sent
/// them. The whole body is limited by [`BodyLimit`], 2 MiB by default, like any other body.
#[derive(Debug)]
pub struct Multipart(multer::Multipart<'static>);

/// One field of a [`Multipart`] form: a value, or a file with its name and type. Read it with
/// [`bytes`](Self::bytes) or [`text`](Self::text), or chunk by chunk with
/// [`chunk`](Self::chunk), before asking for the next field.
#[derive(Debug)]
pub struct Field<'a> {
    // `None` only once a method that consumes the field has taken it.
    inner: Option<multer::Field<'static>>,
    _form: PhantomData<&'a mut Multipart>,
}

/// A field borrows its form until it's dropped, so that asking for the next field while this one
/// is alive doesn't compile. `multer` can only detect it at runtime, and would fail the request.
impl Drop for Field<'_> {
    fn drop(&mut self) {}
}

impl Request {
    /// Starts reading the body as a `multipart/form-data` form.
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
        // `multer` asks for a `Send` stream, but a body never leaves the worker that serves its
        // connection, so the wrapper never sees another thread.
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
    /// The next field, or `None` after the last one.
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

    /// The field's name in the form.
    pub fn name(&self) -> Option<&str> {
        self.inner().name()
    }

    /// The name of the uploaded file, as the client gave it. It can be anything, so don't use it
    /// as a path without checking it.
    pub fn file_name(&self) -> Option<&str> {
        self.inner().file_name()
    }

    /// The field's `Content-Type`, such as `image/png` for an uploaded image.
    pub fn content_type(&self) -> Option<&str> {
        self.inner().content_type().map(AsRef::as_ref)
    }

    pub fn headers(&self) -> &HeaderMap {
        self.inner().headers()
    }

    /// Reads the whole field.
    pub async fn bytes(self) -> Result<Bytes, MultipartError> {
        Ok(self.take().bytes().await?)
    }

    /// Reads the whole field as UTF-8 text.
    pub async fn text(self) -> Result<String, MultipartError> {
        Ok(self.take().text().await?)
    }

    /// The next chunk of the field, or `None` at its end. It lets a large upload be written out
    /// as it arrives.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, MultipartError> {
        Ok(self.inner.as_mut().expect(NEVER_FAIL).chunk().await?)
    }
}
