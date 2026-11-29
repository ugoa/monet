use std::time::Duration;

use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};

use crate::{
    Middleware, Next, Request, ResponseFut, error::reject, response::IntoResponse, state::States,
};

/// Lets pages from other origins call the routes it wraps, following the CORS rules that browsers
/// apply. A request without `Origin`, which doesn't come from a browser's cross-origin call, passes
/// through untouched.
///
/// Browsers check a cross-origin call that isn't a simple `GET`, `HEAD` or `POST` with a
/// preflight `OPTIONS` request first. `Cors` answers the preflight itself, also on routes that
/// have no `OPTIONS` handler, with a `204` that lists what is allowed, or a `403` for an origin
/// that isn't. For other requests, it adds the CORS headers to the route's response.
///
/// Wrap it last, so that it runs before middleware such as authentication: a preflight never
/// carries credentials, so authentication would reject it.
///
/// ```
/// use std::time::Duration;
///
/// use http::{Method, header};
/// use monet::{Request, Router, get, middleware::cors::Cors, post};
///
/// async fn items(_req: Request) -> &'static str {
///     "[]"
/// }
///
/// let cors = Cors::new()
///     .allow_origins(["https://app.example.com"])
///     .allow_methods([Method::PUT, Method::DELETE])
///     .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
///     .allow_credentials()
///     .max_age(Duration::from_secs(600));
/// let router = Router::new()
///     .at("/items", get(items).post(items))
///     .wrap(cors);
/// ```
#[derive(Clone, Debug, Default)]
pub struct Cors {
    origins: Origins,
    methods: Vec<Method>,
    headers: Headers,
    credentials: bool,
    expose: Vec<HeaderName>,
    max_age: Option<Duration>,
}

#[derive(Clone, Debug, Default)]
enum Origins {
    #[default]
    None,
    Any,
    List(Vec<HeaderValue>),
}

#[derive(Clone, Debug, Default)]
enum Headers {
    #[default]
    None,
    /// Whatever the preflight asks for, in `Access-Control-Request-Headers`.
    Any,
    List(Vec<HeaderName>),
}

impl Cors {
    /// A `Cors` that allows no origin yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The origins allowed, such as `"https://app.example.com"`, compared without regard to case.
    ///
    /// # Panics
    ///
    /// Panics if an origin isn't a valid header value.
    pub fn allow_origins<I>(mut self, origins: I) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let origins = origins.into_iter().map(|origin| {
            let origin = origin.as_ref();
            HeaderValue::from_str(origin)
                .unwrap_or_else(|_| panic!("`{origin}` isn't a valid origin"))
        });
        self.origins = Origins::List(origins.collect());
        self
    }

    /// Allows every origin, with `Access-Control-Allow-Origin: *`.
    ///
    /// # Panics
    ///
    /// Panics if credentials are allowed, because browsers refuse credentials with `*`. List the
    /// origins instead.
    pub fn allow_any_origin(mut self) -> Self {
        assert!(!self.credentials, "{ANY_WITH_CREDENTIALS}");
        self.origins = Origins::Any;
        self
    }

    /// The methods allowed besides `GET`, `HEAD` and `POST`, which browsers allow anyway.
    pub fn allow_methods(mut self, methods: impl IntoIterator<Item = Method>) -> Self {
        self.methods = methods.into_iter().collect();
        self
    }

    /// The request headers allowed besides the ones that browsers allow anyway, such as `Accept`.
    /// `Content-Type` with a value other than a form or plain text, and `Authorization`, must be
    /// listed.
    pub fn allow_headers(mut self, headers: impl IntoIterator<Item = HeaderName>) -> Self {
        self.headers = Headers::List(headers.into_iter().collect());
        self
    }

    /// Allows every request header that a preflight asks for.
    pub fn allow_any_header(mut self) -> Self {
        self.headers = Headers::Any;
        self
    }

    /// Lets the browser send cookies and `Authorization` with cross-origin calls, and show the
    /// response to the page.
    ///
    /// # Panics
    ///
    /// Panics if any origin is allowed, because browsers refuse credentials with `*`.
    pub fn allow_credentials(mut self) -> Self {
        assert!(
            !matches!(self.origins, Origins::Any),
            "{ANY_WITH_CREDENTIALS}"
        );
        self.credentials = true;
        self
    }

    /// The response headers that the page may read, besides the few that browsers always show,
    /// such as `Content-Type`.
    pub fn expose_headers(mut self, headers: impl IntoIterator<Item = HeaderName>) -> Self {
        self.expose = headers.into_iter().collect();
        self
    }

    /// How long a browser may reuse the answer to a preflight.
    pub fn max_age(mut self, age: Duration) -> Self {
        self.max_age = Some(age);
        self
    }

    fn allows(&self, origin: &HeaderValue) -> bool {
        match &self.origins {
            Origins::None => false,
            Origins::Any => true,
            Origins::List(origins) => origins
                .iter()
                .any(|allowed| allowed.as_bytes().eq_ignore_ascii_case(origin.as_bytes())),
        }
    }

    /// The headers that every allowed response gets.
    fn add_origin(&self, headers: &mut HeaderMap, origin: HeaderValue) {
        let allowed = match self.origins {
            Origins::Any => HeaderValue::from_static("*"),
            _ => origin,
        };
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, allowed);
        if self.credentials {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                HeaderValue::from_static("true"),
            );
        }
    }

    fn preflight(&self, req: &Request, origin: HeaderValue) -> crate::Response {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        let headers = resp.headers_mut();
        self.add_origin(headers, origin);
        if !self.methods.is_empty() {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                join(self.methods.iter().map(Method::as_str)),
            );
        }
        let allowed_headers = match &self.headers {
            Headers::None => None,
            Headers::Any => req
                .headers()
                .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
                .cloned(),
            Headers::List(names) => Some(join(names.iter().map(HeaderName::as_str))),
        };
        if let Some(allowed_headers) = allowed_headers {
            headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, allowed_headers);
        }
        if let Some(age) = self.max_age {
            headers.insert(header::ACCESS_CONTROL_MAX_AGE, age.as_secs().into());
        }
        resp
    }
}

const ANY_WITH_CREDENTIALS: &str =
    "CORS can't allow credentials for any origin, because browsers refuse them with `*`";

fn join<'a>(values: impl Iterator<Item = &'a str>) -> HeaderValue {
    let joined = values.collect::<Vec<_>>().join(", ");
    HeaderValue::from_str(&joined).expect(crate::NEVER_FAIL)
}

impl Middleware for Cors {
    fn transform<'a>(
        &'a self,
        _states: &'a States,
        req: Request,
        next: Next<'a>,
    ) -> ResponseFut<'a> {
        Box::pin(async move {
            let Some(origin) = req.headers().get(header::ORIGIN).cloned() else {
                return next.run(req).await;
            };
            let allowed = self.allows(&origin);
            let is_preflight = req.method() == Method::OPTIONS
                && req
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);

            let mut resp = if !is_preflight {
                next.run(req).await
            } else if allowed {
                self.preflight(&req, origin.clone())
            } else {
                reject(
                    StatusCode::FORBIDDEN,
                    format!("The origin {origin:?} may not call this route"),
                )
            };

            let headers = resp.headers_mut();
            if allowed && !is_preflight {
                self.add_origin(headers, origin);
                if !self.expose.is_empty() {
                    headers.insert(
                        header::ACCESS_CONTROL_EXPOSE_HEADERS,
                        join(self.expose.iter().map(HeaderName::as_str)),
                    );
                }
            }
            // The answer depends on the request's origin, so caches must keep one per origin,
            // unless every origin gets the same `*`.
            if !matches!(self.origins, Origins::Any) {
                headers.append(header::VARY, HeaderValue::from_static("origin"));
            }
            if is_preflight {
                headers.append(
                    header::VARY,
                    HeaderValue::from_static(
                        "access-control-request-method, access-control-request-headers",
                    ),
                );
            }
            resp
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use http::{HeaderMap, Method, StatusCode, header};

    use super::Cors;
    use crate::{
        Request, Response, Router, States,
        body::Body,
        get,
        request::{Extensions, Parts},
        runtime,
    };

    async fn hello(_req: Request) -> &'static str {
        "hello"
    }

    fn send(router: &Router, method: Method, headers: &[(&'static str, &str)]) -> Response {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(*name, value.parse().unwrap());
        }
        let req = Request::from_parts(
            Parts {
                method,
                uri: "/hello".parse().unwrap(),
                version: http::Version::HTTP_11,
                headers: map,
                extensions: Extensions::default(),
                hyper_extensions: Default::default(),
                peer_addr: None,
                tls: false,
            },
            Body::empty(),
        );
        runtime::block_on(router.dispatch(&States::new(), req))
    }

    fn router(cors: Cors) -> Router {
        Router::new().at("/hello", get(hello)).wrap(cors)
    }

    const PREFLIGHT: [(&str, &str); 3] = [
        ("origin", "https://app.example"),
        ("access-control-request-method", "PUT"),
        ("access-control-request-headers", "content-type, x-token"),
    ];

    #[test]
    fn a_preflight_is_answered_even_on_a_route_without_options() {
        let cors = Cors::new()
            .allow_origins(["https://APP.example"])
            .allow_methods([Method::PUT])
            .allow_any_header()
            .max_age(Duration::from_secs(60));
        let resp = send(&router(cors), Method::OPTIONS, &PREFLIGHT);
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        let headers = resp.headers();
        assert_eq!(
            headers["access-control-allow-origin"],
            "https://app.example"
        );
        assert_eq!(headers["access-control-allow-methods"], "PUT");
        assert_eq!(
            headers["access-control-allow-headers"],
            "content-type, x-token"
        );
        assert_eq!(headers["access-control-max-age"], "60");
        assert!(!headers.contains_key("access-control-allow-credentials"));
        let vary: Vec<_> = headers.get_all(header::VARY).iter().collect();
        assert_eq!(
            vary,
            [
                "origin",
                "access-control-request-method, access-control-request-headers"
            ]
        );
    }

    #[test]
    fn an_origin_that_isnt_allowed_gets_no_cors_headers() {
        let router = router(Cors::new().allow_origins(["https://app.example"]));
        let evil = [("origin", "https://evil.example"), PREFLIGHT[1]];
        let resp = send(&router, Method::OPTIONS, &evil);
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(!resp.headers().contains_key("access-control-allow-origin"));

        let resp = send(&router, Method::GET, &evil[..1]);
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!resp.headers().contains_key("access-control-allow-origin"));
    }

    #[test]
    fn a_simple_request_gets_the_cors_headers_on_the_routes_response() {
        let cors = Cors::new()
            .allow_origins(["https://app.example"])
            .allow_credentials()
            .expose_headers([header::ETAG]);
        let resp = send(&router(cors), Method::GET, &PREFLIGHT[..1]);
        assert_eq!(resp.status(), StatusCode::OK);
        let headers = resp.headers();
        assert_eq!(
            headers["access-control-allow-origin"],
            "https://app.example"
        );
        assert_eq!(headers["access-control-allow-credentials"], "true");
        assert_eq!(headers["access-control-expose-headers"], "etag");
        assert_eq!(headers["vary"], "origin");

        let resp = send(
            &router(Cors::new().allow_any_origin()),
            Method::GET,
            &PREFLIGHT[..1],
        );
        assert_eq!(resp.headers()["access-control-allow-origin"], "*");
        assert!(!resp.headers().contains_key("vary"));
    }

    #[test]
    fn a_request_without_origin_passes_through() {
        let router = router(Cors::new().allow_any_origin());
        let resp = send(&router, Method::GET, &[]);
        assert!(!resp.headers().contains_key("access-control-allow-origin"));
        // Without a preflight, an unhandled method still gets its `405`.
        let resp = send(&router, Method::OPTIONS, &[]);
        assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[test]
    #[should_panic(expected = "can't allow credentials for any origin")]
    fn credentials_for_any_origin_panic() {
        let _ = Cors::new().allow_any_origin().allow_credentials();
    }
}
