use http::{HeaderMap, header};

#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
pub struct Form<T>(pub T);

impl<T> std::ops::Deref for Form<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<T> std::ops::DerefMut for Form<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[derive(Debug, Clone, Copy, Default)]
#[must_use]
pub struct Json<T>(pub T);

impl<T> std::ops::Deref for Json<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<T> std::ops::DerefMut for Json<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Query<T>(pub T);

impl<T> std::ops::Deref for Query<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<T> std::ops::DerefMut for Query<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// An HTML response: the body, sent with `Content-Type: text/html; charset=utf-8`. The body is a
/// `String` unless another type is named, so a handler that returns a rendered page can write
/// plain `Html`, as in `Result<Html>`.
#[derive(Clone, Copy, Debug)]
#[must_use]
pub struct Html<T = String>(pub T);

/// Whether the request's `Content-Type` is `expected`, ignoring parameters such as `charset` and
/// the case of the type, as clients may send `application/json; charset=utf-8`. A subtype with
/// `expected`'s subtype as its suffix also counts, such as `application/problem+json`.
pub(super) fn has_content_type(headers: &HeaderMap, expected: &mime::Mime) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<mime::Mime>().ok())
        .is_some_and(|mime| {
            mime.type_() == expected.type_()
                && (mime.subtype() == expected.subtype()
                    || mime.suffix() == Some(expected.subtype()))
        })
}

impl<T> std::ops::Deref for Html<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<T> std::ops::DerefMut for Html<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[derive(Debug)]
pub struct Path<T>(pub T);

impl<T> std::ops::Deref for Path<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<T> std::ops::DerefMut for Path<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// A response that sends the client to another URI, in its `Location` header.
#[derive(Debug, Clone)]
#[must_use]
pub struct Redirect {
    pub(crate) status: http::StatusCode,
    pub(crate) location: String,
}

impl Redirect {
    /// `303 See Other`: the client fetches `uri` with `GET`. This is the usual answer to a form
    /// that was posted, so that reloading the page doesn't post the form again.
    pub fn to(uri: impl Into<String>) -> Self {
        Self::new(http::StatusCode::SEE_OTHER, uri)
    }

    /// `307 Temporary Redirect`: the client repeats the request at `uri`, with the same method
    /// and body.
    pub fn temporary(uri: impl Into<String>) -> Self {
        Self::new(http::StatusCode::TEMPORARY_REDIRECT, uri)
    }

    /// `308 Permanent Redirect`: like [`temporary`](Self::temporary), and clients may remember
    /// it.
    pub fn permanent(uri: impl Into<String>) -> Self {
        Self::new(http::StatusCode::PERMANENT_REDIRECT, uri)
    }

    fn new(status: http::StatusCode, uri: impl Into<String>) -> Self {
        Self {
            status,
            location: uri.into(),
        }
    }
}
