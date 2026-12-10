#![doc = include_str!("docs/router.md")]

use core::panic;
use std::{
    any::Any,
    collections::{HashMap, hash_map::Entry},
    future::ready,
    rc::Rc,
};

use http::{HeaderValue, Method, StatusCode, header};

use crate::{
    NEVER_FAIL, ServeDir,
    handler::{Handler, IntoHandler},
    middleware::{IntoMiddleware, Middleware},
    request::Request,
    response::{IntoResponse, Response, ResponseFut},
    router::url::{
        FALLBACK_PARAM_WILDCARD, MatchedPath, NEST_TAIL_PARAM_WILDCARD, insert_matched_params,
    },
    state::State,
};

type RouteId = usize;

/// Maps request paths to handlers. The [module docs](crate::router) give an overview.
#[derive(Debug, Default)]
pub struct Router {
    matcher: matchit::Router<RouteId>,
    id_to_path: HashMap<RouteId, Rc<str>>,
    routes: Vec<Endpoint>,
    fallback: Chain,
    serve_dir_at_root: bool,
}

impl Router {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn dispatch<'a>(&'a self, mut req: Request, state: &'a State) -> ResponseFut<'a> {
        let uri = req.uri().clone();
        let Ok(matched) = self.matcher.at(uri.path()) else {
            return Box::pin(Next::new(&self.fallback, state).run(req));
        };

        let route_id: RouteId = *matched.value;
        let matched_path = &self.id_to_path[&route_id];
        let endpoint = self.routes.get(route_id).expect(NEVER_FAIL);

        if !matches!(endpoint, Endpoint::NestFallback(_))
            && !matched_path.contains(NEST_TAIL_PARAM_WILDCARD)
        {
            req.insert_ext(MatchedPath(Rc::clone(matched_path)));
        }

        insert_matched_params(&mut req, &matched.params);

        let method = req.method();

        let chain = match endpoint {
            Endpoint::Route(route) => match route.methods.get(method) {
                Some(chain) => chain,
                None => {
                    if method == Method::HEAD
                        && let Some(chain) = route.methods.get(&Method::GET)
                    {
                        chain
                    } else {
                        &route.any
                    }
                }
            },
            Endpoint::NestFallback(chain) => chain,
        };
        Box::pin(Next::new(chain, state).run(req))
    }

    /// Adds a route at `path`, as [Adding routes](crate::router#adding-routes) explains.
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

            match self.matcher.insert(path, new_route_id) {
                Ok(()) => {
                    self.routes.push(other);
                    self.id_to_path.insert(new_route_id, path.into());
                }
                Err(matchit::InsertError::Conflict {
                    with: existing_path,
                }) => {
                    let existing_route_id = self.route_id(&existing_path).expect(NEVER_FAIL);
                    match (&self.routes[existing_route_id], &other) {
                        (_, Endpoint::NestFallback(_)) => (),
                        (Endpoint::NestFallback(_), _) => {
                            self.matcher.remove(existing_path);
                            self.matcher
                                .insert(path, existing_route_id)
                                .unwrap_or_else(|err| panic!("Invalid path `{path}`: `{err}`"));
                            self.routes[existing_route_id] = other;
                            self.id_to_path.insert(existing_route_id, path.into());
                        }
                        _ => panic!("Invalid path `{path}`: conflicts with `{existing_path}`"),
                    }
                }
                Err(err) => panic!("Invalid path `{path}`: {err}"),
            }
        }
        self
    }

    /// Combines the routes of `other` with this router, as
    /// [Merging routers](crate::router#merging-routers) explains.
    pub fn merge(mut self, other: Self) -> Self {
        match (self.has_custom_fallback(), other.has_custom_fallback()) {
            (false, false) => self.fallback = Chain::default(),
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

    /// Mounts `other` under `prefix`, as [Nesting routers](crate::router#nesting-routers) explains.
    pub fn nest(mut self, prefix: &str, other: Self) -> Self {
        assert!(prefix.starts_with('/'));
        assert!(prefix.len() > 1);

        if prefix
            .split('/')
            .any(|seg| seg.starts_with("{*") && seg.ends_with('}') && !seg.ends_with("}}"))
        {
            panic!("Invalid route: nested routes cannot contain wildcards (*)");
        }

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

    /// Serves the files of a directory under `prefix`, as
    /// [Serving files](crate::router#serving-files) explains.
    pub fn serve_dir(mut self, prefix: &str, serve_dir: ServeDir) -> Self {
        assert!(prefix.starts_with('/'));

        let serve_dir = serve_dir.mounted();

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

    /// Runs middleware around the routes added so far, as [Middleware](crate::router#middleware)
    /// explains.
    pub fn wrap<M>(mut self, mw: impl IntoMiddleware<M>) -> Self {
        let mw: Rc<dyn Middleware> = Rc::new(mw.into_middleware());

        self.routes.iter_mut().for_each(|endpoint| match endpoint {
            Endpoint::Route(route) => {
                route
                    .methods
                    .values_mut()
                    .chain([&mut route.any])
                    .for_each(|chain| chain.push(Rc::clone(&mw)));
            }
            Endpoint::NestFallback(chain) => chain.push(Rc::clone(&mw)),
        });
        self.fallback.push(mw);

        self
    }

    /// Sets the handler for paths that match no route, as [Fallback](crate::router#fallback)
    /// explains.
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

    /// Checks that `state` has every state that a handler or middleware of this router takes, and
    /// otherwise returns a message that lists each one that is missing, and who needs it.
    pub fn validate(&self, state: &State) -> Result<(), String> {
        let mut problems = Vec::new();
        let chains = self.routes.iter().flat_map(|endpoint| match endpoint {
            Endpoint::Route(route) => route.methods.values().chain([&route.any]).collect(),
            Endpoint::NestFallback(chain) => vec![chain],
        });
        for chain in chains.chain([&self.fallback]) {
            chain.missing(state, &mut problems);
        }
        if problems.is_empty() {
            return Ok(());
        }
        problems.sort();
        problems.dedup();
        let mut message = String::from("missing state:\n");
        for (who, need) in &problems {
            message.push_str(&format!("  {who} needs the state `{need}`\n"));
        }
        message.push_str(&format!(
            "the states of this worker are: [{}]\nadd the missing ones with `State::new().add(..)`",
            state.names().join(", ")
        ));
        Err(message)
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
    pub state: &'a State,
}

impl std::fmt::Debug for Next<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Next")
            .field("cursor", &self.cursor)
            .finish()
    }
}

impl<'a> Next<'a> {
    pub(crate) fn new(chain: &'a Chain, state: &'a State) -> Self {
        Self {
            chain,
            state,
            cursor: chain.middlewares.len(),
        }
    }

    pub async fn run(mut self, req: Request) -> Response {
        if self.cursor > 0 {
            self.cursor -= 1;
            let mw = &self.chain.middlewares[self.cursor];
            mw.transform(req, self).await
        } else {
            self.chain.handler.call(req, self.state).await
        }
    }
}

#[derive(Debug, Clone)]
enum Endpoint {
    Route(Route),
    NestFallback(Chain),
}

#[derive(Debug, Clone)]
pub struct Route {
    methods: HashMap<Method, Chain>,
    any: Chain,
}

impl Default for Route {
    fn default() -> Self {
        let default_fallback = MethodNotAllowed("".to_string());
        Self {
            methods: HashMap::new(),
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

    /// Adds a `(who, state)` pair to `problems` for each state of this chain that `state` lacks.
    fn missing(&self, state: &State, problems: &mut Vec<(String, &'static str)>) {
        let handler = (
            format!("handler `{}`", self.handler.name()),
            self.handler.required_state(),
        );
        let middlewares = self.middlewares.iter().map(|middleware| {
            (
                format!("middleware `{}`", middleware.name()),
                middleware.required_state(),
            )
        });
        for (who, needs) in [handler].into_iter().chain(middlewares) {
            for need in needs {
                if !state.contains_id(need.id) {
                    problems.push((who.clone(), need.name));
                }
            }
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
        match self.methods.entry(method.clone()) {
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

    pub fn any<M>(mut self, handler: impl IntoHandler<M>) -> Self {
        self.any = Chain::new(Rc::new(handler.into_handler()));
        self
    }

    fn merge(&mut self, other: Route) {
        self.merge_fallback(&other);
        other.methods.iter().for_each(|(method, chain)| {
            match self.methods.entry(method.clone()) {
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

        let mut methods: Vec<&Method> = self.methods.keys().collect();
        if self.methods.contains_key(&Method::GET) && !self.methods.contains_key(&Method::HEAD) {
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
    fn call<'a>(&'a self, _req: Request, _state: &'a State) -> ResponseFut<'a> {
        Box::pin(ready(method_not_allowed(self.0.clone())))
    }
}

#[derive(Debug)]
struct NotFound;

impl Handler for NotFound {
    fn call<'a>(&'a self, _req: Request, _state: &'a State) -> ResponseFut<'a> {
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
