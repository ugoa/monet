use std::{
    any::{Any, TypeId},
    collections::HashMap,
    hash::BuildHasherDefault,
    net::SocketAddr,
    rc::Rc,
};

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Uri, Version, header};
use http_body::Body as _;
use http_body_util::BodyExt;
use serde_core::de::DeserializeOwned;

use crate::{
    body::Body,
    error::{BodyError, BoxError, BytesError, FormError, JsonError, PathError, QueryError},
    middleware::body_limit::{BodyLimit, DEFAULT_BODY_LIMIT},
    router::url::UrlParams,
    state::IdHasher,
    wrappers::{Form, Json, Path, Query},
};

pub struct Parts {
    pub method: Method,

    pub uri: Uri,

    pub version: Version,

    pub headers: HeaderMap<HeaderValue>,

    /// Data that lives for one request, such as path parameters or the authenticated user. Values
    /// needn't be `Clone`, `Send` or `Sync`.
    pub extensions: Extensions,

    /// The extensions that hyper attached to the request, such as its upgrade handle. Values here
    /// are `Clone + Send + Sync`; monet's own [`Extensions`] take any value.
    pub hyper_extensions: http::Extensions,

    /// The address of the client's end of the connection, or `None` for a request that the
    /// server didn't receive, such as one built in a test. Behind a reverse proxy, this is the
    /// proxy's address; the client's own is usually in a header that the proxy sets, such as
    /// `X-Forwarded-For`.
    pub peer_addr: Option<SocketAddr>,

    /// Whether the request came over TLS, on a listener of `Server::bind_tls`. Behind a reverse
    /// proxy that ends TLS itself, this is `false`, and the proxy usually says how the client
    /// connected in a header that it sets, such as `X-Forwarded-Proto`.
    pub tls: bool,
}

pub struct Request {
    pub body: Body,
    pub parts: Parts,
}

impl Request {
    #[inline]
    pub fn method(&self) -> &Method {
        &self.parts.method
    }

    #[inline]
    pub fn method_mut(&mut self) -> &mut Method {
        &mut self.parts.method
    }

    #[inline]
    pub fn uri(&self) -> &Uri {
        &self.parts.uri
    }

    #[inline]
    pub fn uri_mut(&mut self) -> &mut Uri {
        &mut self.parts.uri
    }

    #[inline]
    pub fn version(&self) -> &Version {
        &self.parts.version
    }

    #[inline]
    pub fn version_mut(&mut self) -> &mut Version {
        &mut self.parts.version
    }

    #[inline]
    pub fn headers(&self) -> &HeaderMap {
        &self.parts.headers
    }

    #[inline]
    pub fn into_parts(self) -> (Parts, Body) {
        (self.parts, self.body)
    }

    #[inline]
    pub fn from_parts(parts: Parts, body: Body) -> Request {
        Request { body, parts }
    }

    #[inline]
    pub fn headers_mut(&mut self) -> &mut HeaderMap {
        &mut self.parts.headers
    }

    /// The extensions that hyper attached to the request. See [`Parts::hyper_extensions`].
    #[inline]
    pub fn hyper_extensions(&self) -> &http::Extensions {
        &self.parts.hyper_extensions
    }

    #[inline]
    pub fn hyper_extensions_mut(&mut self) -> &mut http::Extensions {
        &mut self.parts.hyper_extensions
    }

    /// The address of the client's end of the connection. See [`Parts::peer_addr`].
    #[inline]
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.parts.peer_addr
    }

    /// Whether the request came over TLS. See [`Parts::tls`].
    #[inline]
    pub fn is_tls(&self) -> bool {
        self.parts.tls
    }

    pub fn path<T>(&self) -> Result<Path<T>, PathError>
    where
        T: DeserializeOwned,
    {
        match self.ext::<UrlParams>() {
            // Extracting path parameters on a route without any is a mistake in the app.
            Some(UrlParams::PairParams(params)) if params.is_empty() => {
                Err(PathError::MissingParams)
            }
            Some(UrlParams::PairParams(params)) => {
                let mut serializer = form_urlencoded::Serializer::new(String::new());
                params.iter().for_each(|(k, v)| {
                    serializer.append_pair(k, v);
                });
                let encoded_querystring = serializer.finish();

                let parser = form_urlencoded::parse(encoded_querystring.as_bytes());
                let deserializer = serde_html_form::Deserializer::new(parser);
                serde_path_to_error::deserialize(deserializer)
                    .map(Path)
                    .map_err(PathError::Data)
            }
            Some(UrlParams::InvalidUtf8Param { key }) => Err(PathError::InvalidUtf8 {
                key: key.to_string(),
            }),
            None => Err(PathError::MissingParams),
        }
    }

    pub fn query_params<T>(&self) -> Result<Query<T>, QueryError>
    where
        T: DeserializeOwned,
    {
        let query = self.uri().query().unwrap_or_default();
        let parser = form_urlencoded::parse(query.as_bytes());
        let deserializer = serde_html_form::Deserializer::new(parser);
        serde_path_to_error::deserialize(deserializer)
            .map(Query)
            .map_err(QueryError::Data)
    }

    pub fn matched_path(&self) -> Option<&Rc<str>> {
        use crate::router::url::MatchedPath;

        self.ext::<MatchedPath>().map(|s| &s.0)
    }

    pub fn raw_query(&self) -> Option<String> {
        self.uri().query().map(|query| query.to_owned())
    }

    pub async fn into_form<T>(self) -> Result<Form<T>, FormError>
    where
        T: DeserializeOwned,
    {
        fn deserialize<T: DeserializeOwned>(
            bytes: &[u8],
        ) -> Result<Form<T>, serde_path_to_error::Error<serde_html_form::de::Error>> {
            let deserializer = serde_html_form::Deserializer::new(form_urlencoded::parse(bytes));
            serde_path_to_error::deserialize(deserializer)
        }

        if self.method() == Method::GET {
            let query = self.uri().query().unwrap_or_default();
            return deserialize(query.as_bytes()).map_err(FormError::Query);
        }
        if !has_content_type(self.headers(), &mime::APPLICATION_WWW_FORM_URLENCODED) {
            return Err(FormError::MissingContentType);
        }
        let bytes = self.into_bytes().await?;
        deserialize(&bytes).map_err(FormError::Body)
    }

    /// Reads the whole body, up to the limit that [`BodyLimit`] sets, 2 MiB by default. A body
    /// whose `Content-Length` is over the limit is rejected before any of it is read.
    pub async fn into_bytes(self) -> Result<Bytes, BytesError> {
        let limit = self
            .ext::<BodyLimit>()
            .map_or(DEFAULT_BODY_LIMIT, |limit| limit.0);
        if self.body.size_hint().lower() > limit as u64 {
            return Err(BytesError::TooLarge { limit });
        }
        match http_body_util::Limited::new(self.body, limit)
            .collect()
            .await
        {
            Ok(collected) => Ok(collected.to_bytes()),
            Err(err) => match err.downcast::<BodyError>() {
                Ok(err) => Err(BytesError::Body(*err)),
                Err(_) => Err(BytesError::TooLarge { limit }),
            },
        }
    }

    pub async fn into_json<T>(self) -> Result<Json<T>, JsonError>
    where
        T: DeserializeOwned,
    {
        if !has_content_type(self.headers(), &mime::APPLICATION_JSON) {
            return Err(JsonError::MissingContentType);
        }

        let bytes = &self.into_bytes().await?;
        let mut deserializer = serde_json::Deserializer::from_slice(bytes);
        match serde_path_to_error::deserialize(&mut deserializer) {
            Ok(value) => match deserializer.end() {
                Ok(()) => Ok(Json(value)),
                Err(err) => Err(JsonError::Syntax(err)),
            },
            Err(err) if err.inner().is_data() => Err(JsonError::Data(err)),
            Err(err) => Err(JsonError::Syntax(err.into_inner())),
        }
    }

    pub fn ext<T: 'static>(&self) -> Option<&T> {
        self.parts.extensions.get()
    }

    pub fn ext_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.parts.extensions.get_mut()
    }

    pub fn insert_ext<T: 'static>(&mut self, val: T) -> Option<T> {
        self.parts.extensions.insert(val)
    }

    pub fn remove_ext<T: 'static>(&mut self) -> Option<T> {
        self.parts.extensions.remove()
    }
}

/// Turns an `http` request with any body into monet's, such as hyper's request, or one that a test
/// builds with `http::Request::builder()`. It has no peer address and didn't come over TLS.
impl<B> From<http::Request<B>> for Request
where
    B: http_body::Body<Data = Bytes> + 'static,
    B::Error: Into<BoxError>,
{
    fn from(http_req: http::Request<B>) -> Self {
        let (parts, body) = http_req.into_parts();

        Self {
            body: Body::new(body),
            parts: Parts {
                method: parts.method,
                version: parts.version,
                uri: parts.uri,
                headers: parts.headers,
                extensions: Extensions::new(),
                hyper_extensions: parts.extensions,
                peer_addr: None,
                tls: false,
            },
        }
    }
}

fn has_content_type(headers: &HeaderMap, expected: &mime::Mime) -> bool {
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

type AnyMap = HashMap<TypeId, Box<dyn Any>, BuildHasherDefault<IdHasher>>;

#[derive(Default)]
pub struct Extensions(Option<Box<AnyMap>>);

impl Extensions {
    #[inline]
    pub fn new() -> Extensions {
        Extensions(None)
    }

    fn insert<T: 'static>(&mut self, val: T) -> Option<T> {
        self.0
            .get_or_insert_with(Box::default)
            .insert(TypeId::of::<T>(), Box::new(val))
            .and_then(|boxed| boxed.downcast().ok().map(|boxed| *boxed))
    }

    fn get<T: 'static>(&self) -> Option<&T> {
        self.0
            .as_ref()
            .and_then(|map| map.get(&TypeId::of::<T>()))
            .and_then(|boxed| boxed.downcast_ref())
    }

    fn get_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.0
            .as_mut()
            .and_then(|map| map.get_mut(&TypeId::of::<T>()))
            .and_then(|boxed| boxed.downcast_mut())
    }

    fn remove<T: 'static>(&mut self) -> Option<T> {
        self.0
            .as_mut()
            .and_then(|map| map.remove(&TypeId::of::<T>()))
            .and_then(|boxed| boxed.downcast().ok().map(|boxed| *boxed))
    }

    #[inline]
    pub fn clear(&mut self) {
        if let Some(ref mut map) = self.0 {
            map.clear();
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.as_ref().is_none_or(|map| map.is_empty())
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |map| map.len())
    }
}
