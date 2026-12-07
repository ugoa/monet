use core::panic;
use std::{
    any::Any,
    collections::{HashMap, hash_map::Entry},
    future::ready,
    rc::Rc,
};

use http::{HeaderValue, Method, StatusCode, header};
use matchit::InsertError;

use crate::{
    NEVER_FAIL, ServeDir,
    handler::{Handler, IntoHandler},
    middleware::{IntoMiddleware, Middleware},
    request::Request,
    response::{IntoResponse, Response, ResponseFut},
    router::url::{
        FALLBACK_PARAM_WILDCARD, MatchedPath, NEST_TAIL_PARAM_WILDCARD, insert_matched_params,
    },
    state::States,
};

type RouteId = usize;

#[derive(Debug, Default)]
pub struct Router {
    matcher: matchit::Router<RouteId>,
    id_to_path: HashMap<RouteId, Rc<str>>,
    routes: Vec<Endpoint>,
    fallback: Chain,
    // Set when `serve_dir("/", ..)` registered the `/` route, so that `nest` can map it to both
    // `prefix` and `prefix/`.
    serve_dir_at_root: bool,
}

#[derive(Debug, Clone)]
enum Endpoint {
    Route(Route),
    NestFallback(Chain),
}

#[derive(Debug, Clone)]
pub struct Route {
    map: HashMap<Method, Chain>,
    any: Chain,
}

impl Default for Route {
    fn default() -> Self {
        let default_fallback = MethodNotAllowed("".to_string());
        Self {
            map: HashMap::new(),
            any: Chain::new(Rc::new(default_fallback)),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Chain {
    middlewares: Vec<Rc<dyn Middleware>>,
    handler: Rc<dyn Handler>,
}

impl Default for Chain {
    fn default() -> Self {
        Chain {
            middlewares: vec![],
            handler: Rc::new(NotFound),
        }
    }
}

impl Chain {
    fn new(handler: Rc<dyn Handler>) -> Self {
        Chain {
            middlewares: vec![],
            handler: Rc::clone(&handler),
        }
    }

    fn push(&mut self, m: Rc<dyn Middleware>) {
        self.middlewares.push(m.clone());
    }

    pub fn merge(&mut self, other: &Self) {
        for mw in &other.middlewares {
            if !self.middlewares.iter().any(|m| Rc::ptr_eq(m, mw)) {
                self.middlewares.push(Rc::clone(mw));
            }
        }
    }
}

pub fn get<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().get(handler)
}

pub fn post<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().post(handler)
}

pub fn connect<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().connect(handler)
}

pub fn head<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().head(handler)
}

pub fn put<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().put(handler)
}

pub fn patch<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().patch(handler)
}

pub fn delete<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().delete(handler)
}

pub fn trace<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().trace(handler)
}

pub fn options<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().options(handler)
}

pub fn any<M>(handler: impl IntoHandler<M>) -> Route {
    Route::default().any(handler)
}

impl Router {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn dispatch<'a>(&'a self, states: &'a States, mut req: Request) -> ResponseFut<'a> {
        let uri = req.uri().clone();
        let Ok(matched) = self.matcher.at(uri.path()) else {
            return Box::pin(Next::new(&self.fallback, states).run(req));
        };

        let route_id: RouteId = *matched.value;
        let matched_path = &self.id_to_path[&route_id];
        let endpoint = self.routes.get(route_id).expect(NEVER_FAIL);

        // TODO: check serve_dir later
        if !matches!(endpoint, Endpoint::NestFallback(_))
            && !matched_path.contains(NEST_TAIL_PARAM_WILDCARD)
        {
            req.insert_ext(MatchedPath(Rc::clone(matched_path)));
        }

        insert_matched_params(&mut req, &matched.params);

        let method = req.method();

        let chain = match endpoint {
            Endpoint::Route(route) => match route.map.get(method) {
                Some(chain) => chain,
                None => {
                    if method == Method::HEAD
                        && let Some(chain) = route.map.get(&Method::GET)
                    {
                        chain
                    } else {
                        &route.any
                    }
                }
            },
            Endpoint::NestFallback(chain) => chain,
        };
        Box::pin(Next::new(chain, states).run(req))
    }

    pub fn at(self, path: &str, route: Route) -> Self {
        self.insert(path, Endpoint::Route(route))
    }

    fn insert(mut self, path: &str, other: Endpoint) -> Self {
        if let Some(route_id) = self.route_id(path) {
            self.routes
                .get_mut(route_id)
                .expect(NEVER_FAIL)
                .merge(other)
        } else {
            let new_route_id = self.routes.len();

            // When 2 paths are different but they can be mapped to the same uri,
            // conflict happens.
            //
            // For example, /users/{id} and /users/{uuid} are 2 different paths,
            // but they both can map to /users/18. matchit can't decide which is expected,
            // so it throws error.
            match self.matcher.insert(path, new_route_id) {
                Ok(()) => {
                    self.routes.push(other);
                    self.id_to_path.insert(new_route_id, path.into());
                }
                Err(InsertError::Conflict {
                    with: existing_path,
                }) => {
                    let existing_route_id = self.route_id(&existing_path).expect(NEVER_FAIL);
                    match (&self.routes[existing_route_id], &other) {
                        // (/{id}, /{*fallback_wildcard} )
                        //      -> do nothing, fallback shouldn't replace real route
                        (_, Endpoint::NestFallback(_)) => (),
                        // (/{*fallback_wildcard}, /{id})
                        //      -> real route replace fallback
                        (Endpoint::NestFallback(_), _) => {
                            self.matcher.remove(existing_path);
                            self.matcher
                                .insert(path, existing_route_id)
                                // fallback is removed, but /{id} could still conflict with
                                // pre-added /{name}
                                .unwrap_or_else(|err| panic!("Invlid path `{path}`: `{err}`"));
                            self.routes[existing_route_id] = other;
                            self.id_to_path.insert(existing_route_id, path.into());
                        }
                        // (/{name}, /{id}) -> both are real routes, can't decide
                        _ => panic!("Invalid path `{path}`: conflicts with `{existing_path}`"),
                    }
                }
                // panic when other InsertError variants happens.
                Err(err) => panic!("Invalid path `{path}`: {err}"),
            }
        }
        self
    }

    pub fn merge(mut self, other: Self) -> Self {
        match (self.has_custom_fallback(), other.has_custom_fallback()) {
            (false, false) => self.fallback.merge(&other.fallback),
            (false, true) => self.fallback = other.fallback,
            (true, false) => (),
            (true, true) => {
                panic!("Cannot merge two `Router`s that both have a fallback")
            }
        }
        self.serve_dir_at_root |= other.serve_dir_at_root;

        for (id, endpoint) in other.routes.into_iter().enumerate() {
            let path = other.id_to_path.get(&id).expect(NEVER_FAIL);

            self = self.insert(path, endpoint);
        }
        self
    }

    pub fn nest(mut self, prefix: &str, other: Self) -> Self {
        assert!(prefix.starts_with('/'));
        assert!(prefix.len() > 1);

        if prefix
            .split('/')
            .any(|seg| seg.starts_with("{*") && seg.ends_with('}') && !seg.ends_with("}}"))
        {
            panic!("Invalid route: nested routes cannot contain wildcards (*)");
        }

        // Register the inner fallback at these paths, for a prefix of `/api` or `/api/`:
        //
        // /api/{*__private__monet_fallback} -> catches unmatched paths, such as /api/a and /api/a/b
        // /api and /api/                    -> catch the prefix itself, in either form
        if other.has_custom_fallback() {
            let base = prefix.trim_end_matches('/');
            let paths = [
                base.to_string(),
                format!("{base}/"),
                format!("{base}{FALLBACK_PARAM_WILDCARD}"),
            ];
            for path in paths {
                self = self.insert(&path, Endpoint::NestFallback(other.fallback.clone()));
            }
        }

        for (id, endpoint) in other.routes.into_iter().enumerate() {
            let inner_path = other.id_to_path.get(&id).expect(NEVER_FAIL);

            // A directory mounted at the inner root must answer at both `/app` and `/app/`:
            // ServeDir redirects the first to the second and serves the index at the second.
            if other.serve_dir_at_root && &**inner_path == "/" {
                let prefix = prefix.trim_end_matches('/');
                self = self.insert(&format!("{prefix}/"), endpoint.clone());
                self = self.insert(prefix, endpoint);
                continue;
            }

            let new_path = concat_path(prefix, inner_path);
            self = self.insert(&new_path, endpoint);
        }

        self
    }

    pub fn serve_dir(mut self, prefix: &str, serve_dir: ServeDir) -> Self {
        assert!(prefix.starts_with('/'));

        let serve_dir = serve_dir.mounted();

        // When serve_dir is registered at `/`, and nested under another /scope,
        // both `/scope` and `/scope/` will be be handled by inner ServeDir service.
        // serve_dir_at_root is to inform the .nest() for special handling.
        let paths = if prefix == "/" {
            self.serve_dir_at_root = true;
            vec!["/".to_string(), NEST_TAIL_PARAM_WILDCARD.to_string()]
        } else {
            let prefix = prefix.trim_end_matches('/');
            vec![
                prefix.to_string(),
                format!("{prefix}/"),
                format!("{prefix}{NEST_TAIL_PARAM_WILDCARD}"),
            ]
        };
        for path in paths {
            self = self.at(&path, get(serve_dir.clone()));
        }
        self
    }

    pub fn wrap<M>(mut self, mw: impl IntoMiddleware<M>) -> Self {
        let mw: Rc<dyn Middleware> = Rc::new(mw.into_middleware());

        self.routes.iter_mut().for_each(|endpoint| match endpoint {
            Endpoint::Route(route) => {
                route
                    .map
                    .values_mut()
                    .chain([&mut route.any])
                    .for_each(|chain| chain.push(Rc::clone(&mw)));
            }
            Endpoint::NestFallback(chain) => chain.push(Rc::clone(&mw)),
        });
        self.fallback.push(mw);

        self
    }

    pub fn fallback<M>(mut self, handler: impl IntoHandler<M>) -> Self {
        assert!(
            !self.has_custom_fallback(),
            "A `Router` can have only one fallback"
        );
        self.fallback = Chain::new(Rc::new(handler.into_handler()));
        self
    }

    fn has_custom_fallback(&self) -> bool {
        !(&*self.fallback.handler as &dyn Any).is::<NotFound>()
    }

    fn route_id(&self, path: &str) -> Option<RouteId> {
        self.id_to_path
            .iter()
            .find(|&(_, v)| **v == *path)
            .map(|(id, _)| *id)
    }
}

pub struct Next<'a> {
    chain: &'a Chain,
    cursor: usize,
    states: &'a States,
}

impl std::fmt::Debug for Next<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Next")
            .field("cursor", &self.cursor)
            .finish()
    }
}

impl<'a> Next<'a> {
    pub(crate) fn new(chain: &'a Chain, states: &'a States) -> Self {
        Self {
            chain,
            states,
            cursor: chain.middlewares.len(),
        }
    }

    pub async fn run(mut self, req: Request) -> Response {
        if self.cursor > 0 {
            self.cursor -= 1;
            let mw = &self.chain.middlewares[self.cursor];
            mw.transform(self.states, req, self).await
        } else {
            self.chain.handler.call(self.states, req).await
        }
    }
}

impl Route {
    pub fn head<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::HEAD)
    }

    pub fn get<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::GET)
    }

    pub fn post<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::POST)
    }

    pub fn put<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::PUT)
    }

    pub fn patch<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::PATCH)
    }

    pub fn delete<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::DELETE)
    }

    pub fn connect<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::CONNECT)
    }

    pub fn options<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::OPTIONS)
    }

    pub fn trace<M>(self, handler: impl IntoHandler<M>) -> Self {
        self.register(handler, Method::TRACE)
    }

    pub fn register<M>(mut self, handler: impl IntoHandler<M>, method: Method) -> Self {
        match self.map.entry(method.clone()) {
            Entry::Vacant(e) => e.insert(Chain::new(Rc::new(handler.into_handler()))),
            Entry::Occupied(_) => {
                panic!(
                    "Overlapping method route. Cannot add two methods that both handle `{method}`"
                )
            }
        };
        self.update_allow_header();
        self
    }

    /// Replaces the default `405` with `handler`, for the methods that the route doesn't handle.
    pub fn any<M>(mut self, handler: impl IntoHandler<M>) -> Self {
        self.any = Chain::new(Rc::new(handler.into_handler()));
        self
    }

    fn merge(&mut self, other: Route) {
        self.merge_fallback(&other);
        other.map.iter().for_each(|(method, chain)| {
            match self.map.entry(method.clone()) {
                Entry::Vacant(e) => e.insert(chain.clone()),
                Entry::Occupied(_) => {
                    panic!("Cannot add two handlers that both handle `{method}`")
                }
            };
        });
        self.update_allow_header();
    }

    fn allow(&self) -> String {
        const ORDER: [Method; 9] = [
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
            Method::TRACE,
            Method::CONNECT,
        ];

        let mut methods: Vec<&Method> = self.map.keys().collect();
        if self.map.contains_key(&Method::GET) && !self.map.contains_key(&Method::HEAD) {
            methods.push(&Method::HEAD);
        }
        methods.sort_by_key(|method| {
            let rank = ORDER
                .iter()
                .position(|m| m == *method)
                .unwrap_or(ORDER.len());
            (rank, method.as_str())
        });

        let methods: Vec<&str> = methods.iter().map(|method| method.as_str()).collect();
        methods.join(", ")
    }

    fn has_custom_fallback(&self) -> bool {
        !(&*self.any.handler as &dyn Any).is::<MethodNotAllowed>()
    }

    fn update_allow_header(&mut self) {
        if !self.has_custom_fallback() {
            self.any.handler = Rc::new(MethodNotAllowed(self.allow()));
        }
    }

    fn merge_fallback(&mut self, other: &Route) {
        match (self.has_custom_fallback(), other.has_custom_fallback()) {
            (false, true) => self.any = other.any.clone(),
            (false, false) => self.any.merge(&other.any),
            (true, true) => {
                panic!("Cannot merge two Routes on same path that both have a fallback")
            }
            (true, false) => (),
        }
    }
}

impl Endpoint {
    fn merge(&mut self, other: Endpoint) {
        match (self, other) {
            (Endpoint::Route(this), Endpoint::Route(other)) => this.merge(other),
            (Endpoint::Route(_), Endpoint::NestFallback(_)) => (),
            (this @ Endpoint::NestFallback(_), route @ Endpoint::Route(_)) => *this = route,
            (Endpoint::NestFallback(_), Endpoint::NestFallback(_)) => {
                panic!("Cannot merge two Routers that both have fallbacks")
            }
        }
    }
}

#[derive(Debug)]
struct MethodNotAllowed(String);

impl Handler for MethodNotAllowed {
    fn call<'a>(&'a self, _states: &'a States, _req: Request) -> ResponseFut<'a> {
        Box::pin(ready(method_not_allowed(self.0.clone())))
    }
}

#[derive(Debug)]
struct NotFound;

impl Handler for NotFound {
    fn call<'a>(&'a self, _states: &'a States, _req: Request) -> ResponseFut<'a> {
        Box::pin(ready(StatusCode::NOT_FOUND.into_response()))
    }
}

pub(crate) fn method_not_allowed(allowed: String) -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(
            header::ALLOW,
            HeaderValue::try_from(allowed).expect(NEVER_FAIL),
        )],
    )
        .into_response()
}

fn concat_path(prefix: &str, rest: &str) -> String {
    debug_assert!(prefix.starts_with('/'));
    debug_assert!(rest.starts_with('/'));

    if prefix.ends_with('/') {
        format!("{prefix}{}", rest.trim_start_matches('/'))
    } else if rest == "/" {
        prefix.to_string()
    } else {
        format!("{prefix}{rest}")
    }
}

pub(crate) mod url {

    use std::rc::Rc;

    use matchit::Params;

    use crate::Request;

    pub(crate) const NEST_TAIL_PARAM: &str = "__private__monet_nest_tail_param";
    pub(crate) const NEST_TAIL_PARAM_WILDCARD: &str = "/{*__private__monet_nest_tail_param}";

    pub(crate) const FALLBACK_PARAM: &str = "__private__monet_fallback";
    pub(crate) const FALLBACK_PARAM_WILDCARD: &str = "/{*__private__monet_fallback}";

    type PairParams = Vec<(Rc<str>, Rc<str>)>;

    #[derive(Clone, Debug)]
    pub(crate) enum UrlParams {
        PairParams(PairParams),
        InvalidUtf8Param { key: Rc<str> },
    }

    pub(super) fn insert_matched_params(req: &mut Request, params: &Params<'_, '_>) {
        if let Some(tail) = params.get(NEST_TAIL_PARAM) {
            req.insert_ext(MatchedNestedPath(tail.into()));
        }

        let current_params: Option<&mut UrlParams> = req.ext_mut();

        if let Some(UrlParams::InvalidUtf8Param { .. }) = current_params {
            return;
        }

        let pair_params: Result<PairParams, Rc<str>> = params
            .iter()
            .filter(|(k, _)| !k.starts_with(NEST_TAIL_PARAM) && !k.starts_with(FALLBACK_PARAM))
            .map(|(k, v)| {
                percent_decode(v)
                    .map(|decoded| (Rc::from(k), decoded))
                    .ok_or(Rc::from(k))
            })
            .collect();

        match (current_params, pair_params) {
            (None, Ok(params)) => {
                req.insert_ext(UrlParams::PairParams(params));
            }
            (Some(UrlParams::PairParams(current)), Ok(params)) => {
                current.extend(params);
            }
            (_, Err(invalid_key)) => {
                req.insert_ext(UrlParams::InvalidUtf8Param { key: invalid_key });
            }
            (Some(UrlParams::InvalidUtf8Param { .. }), _) => {
                unreachable!("we check for this state earlier in this method")
            }
        }
    }

    fn percent_decode<S>(s: S) -> Option<Rc<str>>
    where
        S: AsRef<str>,
    {
        percent_encoding::percent_decode(s.as_ref().as_bytes())
            .decode_utf8()
            .ok()
            .map(|decoded| decoded.as_ref().into())
    }

    #[derive(Clone, Debug)]
    pub(crate) struct MatchedNestedPath(pub(crate) Rc<str>);

    #[derive(Clone, Debug)]
    pub struct MatchedPath(pub Rc<str>);
}

#[cfg(test)]
mod tests {
    use http::StatusCode;

    use crate::test::{TestRequest, text};

    fn send(req: TestRequest<'_>) -> (StatusCode, String) {
        crate::runtime::block_on(async {
            let resp = req.await;
            (resp.status(), text(resp).await)
        })
    }

    mod basic {
        use http::{HeaderValue, StatusCode};

        use crate::{Next, Request, Response, Router, get, post};

        #[test]
        #[should_panic(expected = "Cannot add two handlers that both handle `GET`")]
        fn merge_test1() {
            let app5 = Router::new().at("/hi", get(hello));
            let app6 = Router::new().at("/hi", get(hi));
            app5.merge(app6);
        }

        #[test]
        #[should_panic(expected = "Cannot merge two Routes on same path that both have a fallback")]
        fn merge_test2() {
            let app3 = Router::new().at("/hello", get(hello).any(no_support));
            let app4 = Router::new().at("/hello", post(hi).any(no_support));
            app3.merge(app4);
        }

        #[test]
        #[should_panic(expected = "Cannot merge two `Router`s that both have a fallback")]
        fn merge_test3() {
            let app1 = Router::new().at("/hello", get(hello)).fallback(notfound);
            let app2 = Router::new().at("/hi", get(hi)).fallback(notfound);
            app1.merge(app2);
        }

        async fn hello(_req: Request) -> &'static str {
            "hello"
        }

        async fn hi(_req: Request) -> &'static str {
            "hello"
        }

        async fn notfound(_req: Request) -> (StatusCode, &'static str) {
            (StatusCode::NOT_FOUND, "Page not Found")
        }

        async fn no_support(_req: Request) -> String {
            format!("No support for {} METHOD at this route", _req.method())
        }

        #[test]
        fn wrap_middleware_ok() {
            Router::new().at("/", get(hello)).wrap(middleware_api);
        }

        async fn middleware_api(req: Request, next: Next<'_>) -> Response {
            let mut resp = next.run(req).await;
            resp.headers_mut()
                .insert("mark", HeaderValue::from_static("modified"));
            resp
        }

        #[test]
        fn nest_route_ok() {
            let app1 = Router::new().at("/world", get(hello)).fallback(notfound);
            Router::new().nest("/hello", app1);
        }
    }

    mod states {
        use std::cell::Cell;

        use http::HeaderValue;

        use crate::{
            Middleware, Next, Request, Response, Router, States, get,
            response::ResponseFut,
            test::{TestClient, text},
        };

        #[test]
        fn handler_with_states() {
            struct Auth;
            struct Config;

            async fn request_only(_req: Request) -> &'static str {
                "request"
            }
            async fn one_state(_req: Request, _auth: &Auth) -> &'static str {
                "one state"
            }
            async fn two_states(_req: Request, _auth: &Auth, _cfg: &Config) -> &'static str {
                "two states"
            }
            async fn two_states_swapped(
                _req: Request,
                _cfg: &Config,
                _auth: &Auth,
            ) -> &'static str {
                "two states, swapped"
            }

            let _router = Router::new()
                .at("/request", get(request_only))
                .at("/state", get(one_state))
                .at("/two", get(two_states))
                .at("/two-swapped", get(two_states_swapped))
                .at("/closure", get(async |_req: Request| "closure"))
                .at(
                    "/closure-state",
                    get(async |_req: Request, _auth: &Auth| "closure with a state"),
                );
        }

        struct Auth(Cell<u32>);
        struct Visits(Cell<u32>);
        struct Config(&'static str);
        struct Audit(Cell<u32>);

        async fn login(_req: Request, auth: &Auth) -> String {
            auth.0.set(auth.0.get() + 1);
            format!("login #{}", auth.0.get())
        }
        async fn who(_req: Request, auth: &Auth) -> String {
            format!("{} login(s)", auth.0.get())
        }
        async fn banner(_req: Request, cfg: &Config, visits: &Visits) -> String {
            format!("{} after {} visit(s)", cfg.0, visits.0.get())
        }

        async fn count_visits(req: Request, next: Next<'_>, visits: &Visits) -> Response {
            visits.0.set(visits.0.get() + 1);
            next.run(req).await
        }
        async fn tag(req: Request, next: Next<'_>, cfg: &Config, visits: &Visits) -> Response {
            let mut resp = next.run(req).await;
            let value = format!("{}-{}", cfg.0, visits.0.get());
            resp.headers_mut()
                .insert("x-tag", HeaderValue::from_str(&value).unwrap());
            resp
        }

        struct AuditMw;
        impl Middleware for AuditMw {
            fn transform<'a>(
                &'a self,
                states: &'a States,
                req: Request,
                next: Next<'a>,
            ) -> ResponseFut<'a> {
                Box::pin(async move {
                    let audit = states.expect::<Audit>();
                    audit.0.set(audit.0.get() + 10);
                    next.run(req).await
                })
            }
        }

        fn auth_router() -> Router {
            Router::new().at("/login", get(login)).at("/who", get(who))
        }

        fn all_states() -> States {
            States::new()
                .add(Auth(Cell::new(0)))
                .add(Visits(Cell::new(0)))
                .add(Config("hello"))
                .add(Audit(Cell::new(0)))
        }

        #[test]
        fn states_are_found_by_type() {
            let states = States::new().add(Auth(Cell::new(1))).add(Config("c"));

            assert_eq!(states.len(), 2);
            assert!(states.contains::<Auth>() && states.contains::<Config>());
            assert!(!states.contains::<Visits>());
            assert_eq!(states.expect::<Auth>().0.get(), 1);
            assert_eq!(states.expect::<Config>().0, "c");
            assert!(states.get::<Visits>().is_none());
        }

        #[test]
        #[should_panic(expected = "was added twice")]
        fn the_same_state_type_can_not_be_added_twice() {
            let _ = States::new().add(Config("a")).add(Config("b"));
        }

        #[test]
        #[should_panic(expected = "no state of type")]
        fn expect_panics_for_a_missing_state() {
            States::new().add(Config("a")).expect::<Visits>();
        }

        #[test]
        fn flat_states_work_through_a_router() {
            let router = Router::new()
                .at("/banner", get(banner))
                .nest("/auth", auth_router())
                .wrap(count_visits)
                .wrap(tag)
                .wrap(AuditMw);
            let client = TestClient::new((router, all_states()));

            crate::runtime::block_on(async {
                let mut seen = Vec::new();
                for uri in ["/banner", "/auth/login", "/auth/login", "/auth/who"] {
                    let resp = client.get(uri).await;
                    let tag = resp
                        .headers()
                        .get("x-tag")
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned();
                    seen.push((text(resp).await, tag));
                }

                assert_eq!(
                    seen[0],
                    ("hello after 1 visit(s)".to_string(), "hello-1".to_string())
                );
                assert_eq!(seen[1], ("login #1".to_string(), "hello-2".to_string()));
                assert_eq!(seen[2], ("login #2".to_string(), "hello-3".to_string()));
                assert_eq!(seen[3], ("2 login(s)".to_string(), "hello-4".to_string()));
                assert_eq!(client.states().expect::<Audit>().0.get(), 40);
            });
        }

        #[test]
        fn modules_can_be_merged_and_nested_without_any_state_type() {
            let _router = Router::new()
                .merge(Router::new().at("/banner", get(banner)))
                .nest("/a", auth_router())
                .nest("/b", auth_router());
        }

        #[test]
        fn the_order_of_the_states_does_not_matter() {
            async fn forward(_req: Request, auth: &Auth, cfg: &Config) -> String {
                format!("{}:{}", auth.0.get(), cfg.0)
            }
            async fn backward(_req: Request, cfg: &Config, auth: &Auth) -> String {
                format!("{}:{}", auth.0.get(), cfg.0)
            }
            async fn mw_forward(
                req: Request,
                next: Next<'_>,
                auth: &Auth,
                cfg: &Config,
            ) -> Response {
                let mut resp = next.run(req).await;
                resp.headers_mut().insert(
                    "x-forward",
                    HeaderValue::from_str(&format!("{}:{}", auth.0.get(), cfg.0)).unwrap(),
                );
                resp
            }
            async fn mw_backward(
                req: Request,
                next: Next<'_>,
                cfg: &Config,
                auth: &Auth,
            ) -> Response {
                let mut resp = next.run(req).await;
                resp.headers_mut().insert(
                    "x-backward",
                    HeaderValue::from_str(&format!("{}:{}", auth.0.get(), cfg.0)).unwrap(),
                );
                resp
            }

            let router = Router::new()
                .at("/forward", get(forward))
                .at("/backward", get(backward))
                .wrap(mw_forward)
                .wrap(mw_backward);
            let states = States::new().add(Auth(Cell::new(7))).add(Config("c"));
            let client = TestClient::new((router, states));

            crate::runtime::block_on(async {
                for uri in ["/forward", "/backward"] {
                    let resp = client.get(uri).await;
                    assert_eq!(resp.headers().get("x-forward").unwrap(), "7:c");
                    assert_eq!(resp.headers().get("x-backward").unwrap(), "7:c");
                    assert_eq!(text(resp).await, "7:c");
                }
            });
        }

        macro_rules! numbered_states {
        ($($name:ident),+) => { $(struct $name(u32);)+ };
    }
        #[rustfmt::skip]
    numbered_states!(P1, P2, P3, P4, P5, P6, P7, P8, P9, P10, P11, P12, P13, P14, P15, P16, P17, P18, P19, P20, P21, P22, P23);

        fn numbered_states() -> States {
            States::new()
                .add(P1(1))
                .add(P2(2))
                .add(P3(3))
                .add(P4(4))
                .add(P5(5))
                .add(P6(6))
                .add(P7(7))
                .add(P8(8))
                .add(P9(9))
                .add(P10(10))
                .add(P11(11))
                .add(P12(12))
                .add(P13(13))
                .add(P14(14))
                .add(P15(15))
                .add(P16(16))
                .add(P17(17))
                .add(P18(18))
                .add(P19(19))
                .add(P20(20))
                .add(P21(21))
                .add(P22(22))
                .add(P23(23))
        }

        #[allow(clippy::too_many_arguments)]
        async fn sum_of_all(
            _req: Request,
            p1: &P1,
            p2: &P2,
            p3: &P3,
            p4: &P4,
            p5: &P5,
            p6: &P6,
            p7: &P7,
            p8: &P8,
            p9: &P9,
            p10: &P10,
            p11: &P11,
            p12: &P12,
            p13: &P13,
            p14: &P14,
            p15: &P15,
            p16: &P16,
            p17: &P17,
            p18: &P18,
            p19: &P19,
            p20: &P20,
            p21: &P21,
            p22: &P22,
            p23: &P23,
        ) -> String {
            let sum = p1.0
                + p2.0
                + p3.0
                + p4.0
                + p5.0
                + p6.0
                + p7.0
                + p8.0
                + p9.0
                + p10.0
                + p11.0
                + p12.0
                + p13.0
                + p14.0
                + p15.0
                + p16.0
                + p17.0
                + p18.0
                + p19.0
                + p20.0
                + p21.0
                + p22.0
                + p23.0;
            sum.to_string()
        }

        #[allow(clippy::too_many_arguments)]
        async fn sum_of_all_backwards(
            req: Request,
            next: Next<'_>,
            p23: &P23,
            p22: &P22,
            p21: &P21,
            p20: &P20,
            p19: &P19,
            p18: &P18,
            p17: &P17,
            p16: &P16,
            p15: &P15,
            p14: &P14,
            p13: &P13,
            p12: &P12,
            p11: &P11,
            p10: &P10,
            p9: &P9,
            p8: &P8,
            p7: &P7,
            p6: &P6,
            p5: &P5,
            p4: &P4,
            p3: &P3,
            p2: &P2,
            p1: &P1,
        ) -> Response {
            let sum = p1.0
                + p2.0
                + p3.0
                + p4.0
                + p5.0
                + p6.0
                + p7.0
                + p8.0
                + p9.0
                + p10.0
                + p11.0
                + p12.0
                + p13.0
                + p14.0
                + p15.0
                + p16.0
                + p17.0
                + p18.0
                + p19.0
                + p20.0
                + p21.0
                + p22.0
                + p23.0;
            let mut resp = next.run(req).await;
            resp.headers_mut()
                .insert("x-sum", HeaderValue::from_str(&sum.to_string()).unwrap());
            resp
        }

        #[test]
        fn a_handler_and_a_middleware_can_take_23_states() {
            let router = Router::new()
                .at("/sum", get(sum_of_all))
                .wrap(sum_of_all_backwards);
            let client = TestClient::new((router, numbered_states()));

            crate::runtime::block_on(async {
                let resp = client.get("/sum").await;
                assert_eq!(resp.headers().get("x-sum").unwrap(), "276");
                assert_eq!(text(resp).await, "276");
            });
        }
    }

    mod path_errors {
        use http::StatusCode;
        use serde::Deserialize;

        use crate::{
            IntoResponse, Next, Path, Request, Response, Router,
            body::Body,
            get,
            router::{any, url::MatchedPath},
            test::TestClient,
        };
        use super::send;

        #[derive(Deserialize)]
        struct User {
            id: u32,
        }

        async fn user(req: Request) -> Response {
            match req.path::<User>() {
                Ok(Path(user)) => user.id.to_string().into_response(),
                Err(e) => e.into_response(),
            }
        }

        fn status(client: &TestClient, uri: &str) -> StatusCode {
            crate::runtime::block_on(client.get(uri)).status()
        }

        #[test]
        fn bad_path_values_are_client_errors() {
            let client = TestClient::new(
                Router::new()
                    .at("/users/{id}", get(user))
                    .at("/raw/{id}", get(user)),
            );
            assert_eq!(status(&client, "/users/7"), StatusCode::OK);
            assert_eq!(status(&client, "/users/abc"), StatusCode::BAD_REQUEST);
            assert_eq!(status(&client, "/raw/%FF"), StatusCode::BAD_REQUEST);
        }

        #[test]
        fn path_params_missing_outside_the_router_is_a_server_error() {
            let req = http::Request::get("/users/7").body(Body::empty()).unwrap();
            let resp = crate::runtime::block_on(user(req.into()));
            assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        }
        /// A middleware that replaces the body, as one that decompresses it would.
        async fn replace_body(req: Request, next: Next<'_>) -> Response {
            let (parts, _body) = req.into_parts();
            next.run(Request::from_parts(parts, Body::empty())).await
        }

        #[test]
        fn path_params_survive_a_request_split_and_joined_again() {
            let client = TestClient::new(
                Router::new()
                    .at("/users/{id}", get(user))
                    .wrap(replace_body),
            );
            assert_eq!(status(&client, "/users/7"), StatusCode::OK);
        }

        #[test]
        fn extract_matched_path_from_request() {
            let client = TestClient::new(Router::new().at(
                "/{a}",
                get(|req: Request| async move { req.ext::<MatchedPath>().unwrap().0.to_string() }),
            ));

            let resp = send(client.get("/matchme"));
            assert_eq!(resp.1, "/{a}");
        }

        #[test]
        fn shall_ok_to_extract_matched_path_from_inner_nested_router() {
            let client =
                TestClient::new(Router::new().nest(
                    "/{a}",
                    Router::new().at(
                        "/{b}",
                        get(|req: Request| async move {
                            req.ext::<MatchedPath>().unwrap().0.to_string()
                        }),
                    ),
                ));

            let resp = send(client.get("/foo/bar"));
            assert_eq!(resp.1, "/{a}/{b}");
        }

        #[test]
        fn a_nested_fallback_has_no_matched_path() {
            let client = TestClient::new(Router::new().nest(
                "/{a}",
                Router::new().fallback(|req: Request| async move {
                    format!("{:?}", req.ext::<MatchedPath>().map(|m| m.0.to_string()))
                }),
            ));
            for uri in ["/foo", "/foo/", "/foo/bar"] {
                assert_eq!(send(client.get(uri)).1, "None");
            }
        }

        #[test]
        fn an_any_route_has_its_matched_path() {
            let client =
                TestClient::new(Router::new().nest(
                    "/{a}",
                    Router::new().at(
                        "/{b}",
                        any(|req: Request| async move {
                            req.ext::<MatchedPath>().unwrap().0.to_string()
                        }),
                    ),
                ));
            assert_eq!(send(client.get("/foo/bar")).1, "/{a}/{b}");
        }
    }

    mod fallbacks {
        use http::StatusCode;

        use crate::{
            Request, Router, get,
            router::{any, post},
            test::{TestClient, TestRequest},
        };
        use super::send;

        async fn page(_req: Request) -> &'static str {
            "page"
        }

        async fn site_fallback(req: Request) -> String {
            format!("site fallback for {}", req.uri().path())
        }

        async fn api_fallback(req: Request) -> String {
            format!("api fallback for {}", req.uri().path())
        }

        // A gate that answers every request itself, to show which requests a middleware sees.
        async fn teapot(_req: Request, _next: crate::Next<'_>) -> StatusCode {
            StatusCode::IM_A_TEAPOT
        }

        #[test]
        fn an_unhandled_method_runs_through_the_routes_middleware() {
            let client = TestClient::new(Router::new().at("/page", get(page)).wrap(teapot));
            assert_eq!(send(client.put("/page")).0, StatusCode::IM_A_TEAPOT);

            let client = TestClient::new(Router::new().at("/any", any(page)).wrap(teapot));
            assert_eq!(send(client.put("/any")).0, StatusCode::IM_A_TEAPOT);
        }

        #[test]
        fn merged_routes_without_a_fallback_answer_the_405_through_both_sides_middleware() {
            let gated = || Router::new().at("/page", get(page)).wrap(teapot);
            let open = || Router::new().at("/page", post(page));

            for client in [gated().merge(open()), open().merge(gated())].map(TestClient::new) {
                assert_eq!(send(client.get("/page")).0, StatusCode::IM_A_TEAPOT);
                assert_eq!(send(client.post("/page")).0, StatusCode::OK);
                assert_eq!(send(client.put("/page")).0, StatusCode::IM_A_TEAPOT);
            }

            let client = TestClient::new(
                Router::new()
                    .at("/page", get(page))
                    .merge(Router::new().at("/page", post(page))),
            );
            assert_eq!(send(client.put("/page")).0, StatusCode::METHOD_NOT_ALLOWED);
        }

        #[test]
        fn a_method_fallback_keeps_its_own_middleware_through_a_merge() {
            let gated = || {
                Router::new()
                    .at("/page", get(page).any(api_fallback))
                    .wrap(teapot)
            };
            let open = || Router::new().at("/page", post(page));
            for client in [gated().merge(open()), open().merge(gated())].map(TestClient::new) {
                assert_eq!(send(client.put("/page")).0, StatusCode::IM_A_TEAPOT);
            }

            let gated = || Router::new().at("/page", get(page)).wrap(teapot);
            let open = || Router::new().at("/page", post(page).any(api_fallback));
            for client in [gated().merge(open()), open().merge(gated())].map(TestClient::new) {
                let (status, body) = send(client.put("/page"));
                assert_eq!(status, StatusCode::OK);
                assert_eq!(body, "api fallback for /page");
            }
        }

        #[test]
        fn an_unmatched_path_gets_a_404_without_a_fallback() {
            let client = TestClient::new(Router::new().at("/page", get(page)));
            assert_eq!(send(client.get("/nowhere")).0, StatusCode::NOT_FOUND);
        }

        #[test]
        fn an_unhandled_method_gets_a_405_without_a_fallback() {
            let client =
                TestClient::new(Router::new().at("/page", get(page)).at("/form", post(page)));
            assert_eq!(
                send(client.delete("/page")).0,
                StatusCode::METHOD_NOT_ALLOWED
            );
            assert_eq!(send(client.get("/form")).0, StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(send(client.head("/page")).0, StatusCode::OK);
        }

        fn allow(req: TestRequest<'_>) -> Option<String> {
            let resp = crate::runtime::block_on(req);
            resp.headers()
                .get(http::header::ALLOW)
                .map(|value| value.to_str().unwrap().to_owned())
        }

        #[test]
        fn a_405_lists_the_allowed_methods() {
            let client = TestClient::new(
                Router::new()
                    .at("/page", get(page).delete(page).post(page))
                    .at("/form", post(page))
                    .at("/both", get(page).head(page)),
            );
            assert_eq!(
                allow(client.put("/page")).as_deref(),
                Some("GET, HEAD, POST, DELETE")
            );
            assert_eq!(allow(client.get("/form")).as_deref(), Some("POST"));
            assert_eq!(allow(client.put("/both")).as_deref(), Some("GET, HEAD"));
        }

        #[test]
        fn a_route_fallback_handles_every_method_that_the_route_does_not() {
            let client = TestClient::new(
                Router::new()
                    .at("/page", get(page).any(api_fallback))
                    .at("/any", any(page)),
            );
            assert_eq!(send(client.put("/page")).0, StatusCode::OK);
            assert_eq!(send(client.put("/any")).1, "page");
        }

        fn body(client: &TestClient, uri: &str) -> String {
            send(client.get(uri)).1
        }

        #[test]
        fn a_real_route_wins_over_the_fallback_in_either_order() {
            let client = TestClient::new(
                Router::new()
                    .fallback(site_fallback)
                    .at("/", get(page))
                    .at("/{id}", get(page)),
            );
            assert_eq!(body(&client, "/"), "page");
            assert_eq!(body(&client, "/7"), "page");
            assert_eq!(body(&client, "/7/deep"), "site fallback for /7/deep");
            assert_eq!(send(client.post("/")).0, StatusCode::METHOD_NOT_ALLOWED);
        }

        #[test]
        #[should_panic(expected = "A `Router` can have only one fallback")]
        fn a_router_can_have_only_one_fallback() {
            Router::new().fallback(api_fallback).fallback(site_fallback);
        }

        #[test]
        fn a_nested_fallback_handles_unmatched_paths_under_its_prefix() {
            let api = Router::new().at("/users", get(page)).fallback(api_fallback);
            let client = TestClient::new(
                Router::new()
                    .at("/", get(page))
                    .nest("/api", api)
                    .fallback(site_fallback),
            );

            assert_eq!(body(&client, "/api/users"), "page");
            assert_eq!(body(&client, "/api/nope"), "api fallback for /api/nope");
            assert_eq!(body(&client, "/api"), "api fallback for /api");
            assert_eq!(body(&client, "/api/"), "api fallback for /api/");
            assert_eq!(body(&client, "/apix"), "site fallback for /apix");
            assert_eq!(body(&client, "/nope"), "site fallback for /nope");
        }

        #[test]
        fn a_nested_fallback_covers_both_forms_of_a_prefix_with_a_slash() {
            let api = Router::new().at("/", get(page)).fallback(api_fallback);
            let client = TestClient::new(Router::new().nest("/api/", api).fallback(site_fallback));

            assert_eq!(body(&client, "/api/"), "page");
            assert_eq!(body(&client, "/api"), "api fallback for /api");
            assert_eq!(body(&client, "/api/nope"), "api fallback for /api/nope");
        }

        #[test]
        fn a_real_route_at_either_form_of_the_prefix_wins_over_the_nested_fallback() {
            let api = Router::new().at("/", get(page)).fallback(api_fallback);
            let client = TestClient::new(Router::new().nest("/api", api));

            assert_eq!(body(&client, "/api"), "page");
            assert_eq!(body(&client, "/api/"), "api fallback for /api/");

            let api = Router::new().fallback(api_fallback);
            let client = TestClient::new(Router::new().at("/api/", get(page)).nest("/api", api));
            assert_eq!(body(&client, "/api/"), "page");
            assert_eq!(body(&client, "/api"), "api fallback for /api");
        }

        #[test]
        fn a_nested_router_without_a_fallback_uses_the_outer_one() {
            let api = Router::new().at("/users", get(page));
            let client = TestClient::new(Router::new().nest("/api", api).fallback(site_fallback));
            assert_eq!(body(&client, "/api/nope"), "site fallback for /api/nope");
        }

        #[test]
        fn the_most_specific_nested_fallback_wins() {
            let v1 = Router::new().fallback(site_fallback);
            let api = Router::new().nest("/v1", v1).fallback(api_fallback);
            let client = TestClient::new(Router::new().nest("/api", api));

            assert_eq!(body(&client, "/api/v1/x"), "site fallback for /api/v1/x");
            assert_eq!(body(&client, "/api/v2/x"), "api fallback for /api/v2/x");
            assert_eq!(send(client.get("/other")).0, StatusCode::NOT_FOUND);
        }

        #[test]
        fn a_nested_fallback_next_to_a_param_route_covers_only_the_prefix() {
            let users = Router::new().at("/{id}", get(page)).fallback(api_fallback);
            let client =
                TestClient::new(Router::new().nest("/users", users).fallback(site_fallback));

            assert_eq!(body(&client, "/users/7"), "page");
            assert_eq!(body(&client, "/users"), "api fallback for /users");
            assert_eq!(body(&client, "/users/"), "api fallback for /users/");
            assert_eq!(
                body(&client, "/users/7/deep"),
                "site fallback for /users/7/deep"
            );
        }

        #[test]
        fn merge_keeps_nested_fallbacks() {
            let module = Router::new().nest("/api", Router::new().fallback(api_fallback));
            let client = TestClient::new(Router::new().at("/", get(page)).merge(module));
            assert_eq!(body(&client, "/api/nope"), "api fallback for /api/nope");
        }

        #[test]
        fn a_nested_fallback_runs_through_the_middleware_that_wraps_it() {
            let client = TestClient::new(
                Router::new()
                    .nest("/api", Router::new().fallback(api_fallback))
                    .wrap(teapot)
                    .at("/api/", get(page)),
            );
            for uri in ["/api", "/api/nope"] {
                assert_eq!(send(client.get(uri)).0, StatusCode::IM_A_TEAPOT);
            }
            // A route added after the middleware replaces the fallback at its path, without the
            // middleware.
            assert_eq!(body(&client, "/api/"), "page");
        }

        #[test]
        #[should_panic(expected = "Cannot merge two Routers that both have fallbacks")]
        fn two_nested_fallbacks_at_one_prefix_panic() {
            Router::new()
                .nest("/api", Router::new().fallback(api_fallback))
                .nest("/api", Router::new().fallback(site_fallback));
        }

        // Marks the response, to show that the middleware ran without changing the status.
        async fn tag(req: Request, next: crate::Next<'_>) -> crate::Response {
            let mut resp = next.run(req).await;
            resp.headers_mut()
                .insert("x-tag", http::HeaderValue::from_static("tagged"));
            resp
        }

        fn tagged(client: &TestClient, uri: &str) -> (StatusCode, bool) {
            let resp = crate::runtime::block_on(client.get(uri));
            (resp.status(), resp.headers().contains_key("x-tag"))
        }

        #[test]
        fn the_routers_fallback_runs_through_the_middleware_that_wraps_it() {
            let client = TestClient::new(
                Router::new()
                    .at("/page", get(page))
                    .fallback(site_fallback)
                    .wrap(teapot),
            );
            assert_eq!(send(client.get("/nowhere")).0, StatusCode::IM_A_TEAPOT);
        }

        #[test]
        fn a_404_without_a_fallback_runs_through_the_middleware() {
            let client = TestClient::new(Router::new().at("/page", get(page)).wrap(tag));
            assert_eq!(tagged(&client, "/nowhere"), (StatusCode::NOT_FOUND, true));
        }

        #[test]
        fn a_nested_routers_own_middleware_covers_its_fallback() {
            let api = Router::new()
                .at("/users", get(page))
                .fallback(api_fallback)
                .wrap(teapot);
            let client = TestClient::new(Router::new().nest("/api", api).fallback(site_fallback));
            assert_eq!(send(client.get("/api/nope")).0, StatusCode::IM_A_TEAPOT);
            assert_eq!(body(&client, "/nope"), "site fallback for /nope");
        }

        #[test]
        fn a_fallback_added_after_the_middleware_runs_without_it() {
            let client = TestClient::new(
                Router::new()
                    .at("/page", get(page))
                    .wrap(teapot)
                    .fallback(site_fallback),
            );
            assert_eq!(body(&client, "/nowhere"), "site fallback for /nowhere");
        }

        #[test]
        fn merge_keeps_the_fallback_with_its_middleware_in_either_order() {
            let gated = || {
                Router::new()
                    .at("/a", get(page))
                    .fallback(site_fallback)
                    .wrap(teapot)
            };
            let open = || Router::new().at("/b", get(page));
            for client in [gated().merge(open()), open().merge(gated())].map(TestClient::new) {
                assert_eq!(send(client.get("/nowhere")).0, StatusCode::IM_A_TEAPOT);
                assert_eq!(body(&client, "/b"), "page");
            }
        }

        #[test]
        fn merge_without_fallbacks_keeps_the_404_middleware_in_either_order() {
            let wrapped = || Router::new().at("/a", get(page)).wrap(tag);
            let plain = || Router::new().at("/b", get(page));
            for client in [wrapped().merge(plain()), plain().merge(wrapped())].map(TestClient::new)
            {
                assert_eq!(tagged(&client, "/nowhere"), (StatusCode::NOT_FOUND, true));
                assert_eq!(tagged(&client, "/b"), (StatusCode::OK, false));
            }
        }
    }

    mod rejections {
        use std::convert::Infallible;

        use bytes::Bytes;
        use http::{HeaderValue, StatusCode, header::CONTENT_TYPE};
        use http_body::Frame;
        use http_body_util::StreamBody;
        use serde::Deserialize;

        use crate::{
            BodyLimit, Form, IntoResponse, Json, JsonError, Path, Rejection, Request, Router,
            body::Body,
            get, post,
            response::Result,
            test::{TestClient, TestRequest, text},
        };

        #[derive(Deserialize)]
        struct Signup {
            age: u8,
        }

        async fn json(req: Request) -> Result<String> {
            let Json(Signup { age }) = req.into_json().await?;
            Ok(age.to_string())
        }

        async fn form(req: Request) -> Result<String> {
            let Form(Signup { age }) = req.into_form().await?;
            Ok(age.to_string())
        }

        async fn bytes(req: Request) -> Result<String> {
            Ok(req.into_bytes().await?.len().to_string())
        }

        fn post_body<'a>(
            client: &'a TestClient,
            uri: &str,
            content_type: &'static str,
            body: impl Into<Body>,
        ) -> TestRequest<'a> {
            client
                .post(uri)
                .header(CONTENT_TYPE, content_type)
                .body(body)
        }

        fn send(req: TestRequest<'_>) -> (StatusCode, Option<HeaderValue>, String) {
            crate::runtime::block_on(async {
                let resp = req.await;
                let status = resp.status();
                let content_type = resp.headers().get(CONTENT_TYPE).cloned();
                (status, content_type, text(resp).await)
            })
        }

        fn status(req: TestRequest<'_>) -> StatusCode {
            send(req).0
        }

        #[test]
        fn a_body_that_fails_to_deserialize_gets_a_422_as_json_or_as_a_form() {
            let client = TestClient::new(
                Router::new()
                    .at("/json", post(json))
                    .at("/form", post(form)),
            );
            let json = post_body(&client, "/json", "application/json", r#"{"age":"old"}"#);
            let form = post_body(
                &client,
                "/form",
                "application/x-www-form-urlencoded",
                "age=old",
            );
            assert_eq!(status(json), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(status(form), StatusCode::UNPROCESSABLE_ENTITY);
        }

        #[test]
        fn json_that_does_not_parse_gets_a_400() {
            let client = TestClient::new(Router::new().at("/json", post(json)));
            for body in [r#"{"age":"#, r#"{age: 3}"#, r#"{"age":3} trailing"#] {
                let req = post_body(&client, "/json", "application/json", body);
                assert_eq!(status(req), StatusCode::BAD_REQUEST, "{body}");
            }
        }

        #[test]
        fn a_form_in_the_query_string_that_fails_to_deserialize_gets_a_400() {
            let client = TestClient::new(Router::new().at("/form", get(form)));
            let req = client.get("/form?age=old");
            assert_eq!(status(req), StatusCode::BAD_REQUEST);
        }

        #[test]
        fn query_params_and_into_form_read_a_repeated_key_the_same_way() {
            #[derive(Deserialize)]
            struct Tags {
                tag: Vec<String>,
            }
            async fn tags_from_query(req: Request) -> Result<String> {
                let crate::Query(Tags { tag }) = req.query_params()?;
                Ok(tag.join(","))
            }
            async fn tags_from_form(req: Request) -> Result<String> {
                let Form(Tags { tag }) = req.into_form().await?;
                Ok(tag.join(","))
            }
            let client = TestClient::new(
                Router::new()
                    .at("/query", get(tags_from_query))
                    .at("/form", get(tags_from_form).post(tags_from_form)),
            );
            for uri in ["/query?tag=a&tag=b", "/form?tag=a&tag=b"] {
                assert_eq!(send(client.get(uri)).2, "a,b");
            }
            let body = post_body(
                &client,
                "/form",
                "application/x-www-form-urlencoded",
                "tag=a&tag=b",
            );
            assert_eq!(send(body).2, "a,b");
        }

        #[test]
        fn a_rejection_is_plain_text() {
            let client = TestClient::new(Router::new().at("/json", post(json)));
            let req = post_body(&client, "/json", "text/plain", "{}");
            let (status, content_type, body) = send(req);
            assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
            assert_eq!(content_type.unwrap(), "text/plain; charset=utf-8");
            assert_eq!(
                body,
                "Expected a request with `Content-Type: application/json`"
            );
        }

        #[test]
        fn json_and_forms_accept_a_content_type_with_parameters_a_suffix_or_another_case() {
            let client = TestClient::new(
                Router::new()
                    .at("/json", post(json))
                    .at("/form", post(form)),
            );
            for content_type in [
                "application/json; charset=utf-8",
                "application/json;charset=UTF-8",
                "Application/JSON",
                "application/problem+json",
                "application/cloudevents+json; charset=utf-8",
            ] {
                let req = post_body(&client, "/json", content_type, r#"{"age":3}"#);
                assert_eq!(send(req).2, "3", "{content_type}");
            }
            for content_type in [
                "application/x-www-form-urlencoded; charset=UTF-8",
                "Application/X-WWW-Form-Urlencoded",
            ] {
                let req = post_body(&client, "/form", content_type, "age=3");
                assert_eq!(send(req).2, "3", "{content_type}");
            }
        }

        #[test]
        fn a_content_type_that_only_looks_like_json_gets_a_415() {
            let client = TestClient::new(Router::new().at("/json", post(json)));
            for content_type in [
                "application/jsonx",
                "application/json-seq",
                "text/json",
                "text/problem+json",
                "not a type",
            ] {
                let req = post_body(&client, "/json", content_type, r#"{"age":3}"#);
                assert_eq!(
                    status(req),
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "{content_type}"
                );
            }
        }

        #[test]
        fn a_body_over_the_default_limit_gets_a_413() {
            let client = TestClient::new(Router::new().at("/bytes", post(bytes)));
            let at_limit = post_body(
                &client,
                "/bytes",
                "application/octet-stream",
                vec![0; 2 << 20],
            );
            let over_limit = post_body(
                &client,
                "/bytes",
                "application/octet-stream",
                vec![0; (2 << 20) + 1],
            );
            assert_eq!(send(at_limit).2, (2 << 20).to_string());
            assert_eq!(status(over_limit), StatusCode::PAYLOAD_TOO_LARGE);
        }

        #[test]
        fn a_body_without_a_length_is_cut_off_at_the_limit() {
            let client =
                TestClient::new(Router::new().at("/bytes", post(bytes)).wrap(BodyLimit(10)));
            let chunks =
                (0..3).map(|_| Ok::<_, Infallible>(Frame::data(Bytes::from_static(b"1234"))));
            let body = Body::new(StreamBody::new(crate::stream::iter(chunks)));
            let req = client.post("/bytes").body(body);
            assert_eq!(status(req), StatusCode::PAYLOAD_TOO_LARGE);
        }

        #[test]
        fn body_limit_changes_the_limit_for_the_routes_it_wraps() {
            let client = TestClient::new(
                Router::new()
                    .at("/bytes", post(bytes))
                    .nest(
                        "/big",
                        Router::new()
                            .at("/bytes", post(bytes))
                            .wrap(BodyLimit(4 << 20)),
                    )
                    .nest(
                        "/small",
                        Router::new().at("/bytes", post(bytes)).wrap(BodyLimit(4)),
                    ),
            );
            let body = || vec![0; 3 << 20];
            let big = post_body(&client, "/big/bytes", "application/octet-stream", body());
            let default = post_body(&client, "/bytes", "application/octet-stream", body());
            let small = post_body(&client, "/small/bytes", "application/octet-stream", "12345");
            assert_eq!(status(big), StatusCode::OK);
            assert_eq!(status(default), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(status(small), StatusCode::PAYLOAD_TOO_LARGE);
        }

        #[test]
        fn extracting_path_parameters_on_a_route_without_any_is_a_server_error() {
            #[derive(Deserialize)]
            struct Id {
                id: u32,
            }
            async fn user(req: Request) -> Result<String> {
                let Path(Id { id }) = req.path()?;
                Ok(id.to_string())
            }

            let client = TestClient::new(Router::new().at("/user", get(user)));
            let req = client.get("/user");
            assert_eq!(status(req), StatusCode::INTERNAL_SERVER_ERROR);
        }

        #[test]
        fn a_handler_can_mix_monet_errors_status_codes_and_its_own_errors() {
            struct NotFound;
            impl IntoResponse for NotFound {
                fn into_response(self) -> crate::Response {
                    StatusCode::NOT_FOUND.into_response()
                }
            }
            #[derive(Deserialize)]
            struct Who {
                user: String,
            }
            fn find_balance(user: &str) -> std::result::Result<&'static str, NotFound> {
                match user {
                    "alice" => Ok("42"),
                    "bob" => Ok("0"),
                    _ => Err(NotFound),
                }
            }
            async fn balance(req: Request) -> Result<&'static str> {
                let Json(Who { user }) = req.into_json().await?;
                let balance = find_balance(&user)?;
                if balance == "0" {
                    return Err(StatusCode::PAYMENT_REQUIRED.into());
                }
                Ok(balance)
            }

            let client = TestClient::new(Router::new().at("/balance", post(balance)));
            let ask = |body: &'static str| post_body(&client, "/balance", "application/json", body);
            assert_eq!(send(ask(r#"{"user":"alice"}"#)).2, "42");
            assert_eq!(
                status(ask(r#"{"user":"bob"}"#)),
                StatusCode::PAYMENT_REQUIRED
            );
            assert_eq!(status(ask(r#"{"user":"carol"}"#)), StatusCode::NOT_FOUND);
            let not_json = post_body(&client, "/balance", "text/plain", "{}");
            assert_eq!(status(not_json), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }

        #[test]
        fn an_app_can_build_its_own_error_response_from_the_status_and_the_message() {
            struct ApiError(StatusCode, String);

            impl<E: Rejection> From<E> for ApiError {
                fn from(err: E) -> Self {
                    Self(err.status(), err.to_string())
                }
            }

            impl IntoResponse for ApiError {
                fn into_response(self) -> crate::Response {
                    (self.0, format!("error: {}", self.1)).into_response()
                }
            }

            async fn api(req: Request) -> std::result::Result<&'static str, ApiError> {
                let Json(_) = req.into_json::<Signup>().await?;
                Ok("ok")
            }

            let client = TestClient::new(Router::new().at("/api", post(api)));
            let req = post_body(&client, "/api", "application/json", r#"{"age":"old"}"#);
            let (status, _, body) = send(req);
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert!(
                body.starts_with("error: Failed to deserialize the JSON body"),
                "{body}"
            );
        }

        #[test]
        fn a_handler_can_match_the_errors_of_one_method() {
            async fn lenient(req: Request) -> crate::Response {
                match req.into_json::<Signup>().await {
                    Ok(_) => "ok".into_response(),
                    Err(JsonError::MissingContentType) => "please send JSON".into_response(),
                    Err(err) => err.into_response(),
                }
            }

            let client = TestClient::new(Router::new().at("/lenient", post(lenient)));
            let req = post_body(&client, "/lenient", "text/plain", "{}");
            assert_eq!(send(req).2, "please send JSON");
        }
    }
}
