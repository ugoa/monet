#[cfg(test)]
mod tests;
pub(crate) mod url;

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
    routes: Vec<Slot>,
    fallback: Chain,
    // Set when `serve_dir("/", ..)` registered the `/` route, so that `nest` can map it to both
    // `prefix` and `prefix/`.
    serve_dir_at_root: bool,
}

#[derive(Debug, Clone)]
enum Slot {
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
    pub(crate) fn new(handler: Rc<dyn Handler>) -> Self {
        Chain {
            middlewares: vec![],
            handler: Rc::clone(&handler),
        }
    }

    pub(crate) fn push(&mut self, m: Rc<dyn Middleware>) {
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
        let path = req.uri().path().to_string();

        let Ok(matched) = self.matcher.at(path.as_str()) else {
            return Box::pin(Next::new(&self.fallback, states).run(req));
        };

        let route_id: RouteId = *matched.value;
        let matched_path = &self.id_to_path[&route_id];
        let slot = self.routes.get(route_id).expect(NEVER_FAIL);

        // TODO: check serve_dir later
        if !matches!(slot, Slot::NestFallback(_))
            && !matched_path.contains(NEST_TAIL_PARAM_WILDCARD)
        {
            req.insert_ext(MatchedPath(Rc::clone(matched_path)));
        }

        insert_matched_params(&mut req, &matched.params);

        let method = req.method();

        let resp_fut = match slot {
            Slot::Route(route) => match route.map.get(method) {
                Some(chain) => Next::new(chain, states).run(req),
                None => {
                    if method == Method::HEAD
                        && let Some(chain) = route.map.get(&Method::GET)
                    {
                        Next::new(chain, states).run(req)
                    } else {
                        Next::new(&route.any, states).run(req)
                    }
                }
            },
            Slot::NestFallback(chain) => Next::new(chain, states).run(req),
        };

        Box::pin(resp_fut)
    }

    pub fn at(self, path: &str, route: Route) -> Self {
        self.insert(path, Slot::Route(route))
    }

    fn insert(mut self, path: &str, other: Slot) -> Self {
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
                        (_, Slot::NestFallback(_)) => (),
                        // (/{*fallback_wildcard}, /{id})
                        //      -> real route replace fallback
                        (Slot::NestFallback(_), _) => {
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

        for (id, slot) in other.routes.into_iter().enumerate() {
            let path = other.id_to_path.get(&id).expect(NEVER_FAIL);

            self = self.insert(path, slot);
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
                self = self.insert(&path, Slot::NestFallback(other.fallback.clone()));
            }
        }

        for (id, slot) in other.routes.into_iter().enumerate() {
            let inner_path = other.id_to_path.get(&id).expect(NEVER_FAIL);

            // A directory mounted at the inner root must answer at both `/app` and `/app/`:
            // ServeDir redirects the first to the second and serves the index at the second.
            if other.serve_dir_at_root && &**inner_path == "/" {
                let prefix = prefix.trim_end_matches('/');
                self = self.insert(&format!("{prefix}/"), slot.clone());
                self = self.insert(prefix, slot);
                continue;
            }

            let new_path = concat_path(prefix, inner_path);
            self = self.insert(&new_path, slot);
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

        self.routes.iter_mut().for_each(|slot| match slot {
            Slot::Route(route) => {
                route
                    .map
                    .values_mut()
                    .chain([&mut route.any])
                    .for_each(|chain| chain.push(Rc::clone(&mw)));
            }
            Slot::NestFallback(chain) => chain.push(Rc::clone(&mw)),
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
    chain: Chain,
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
    pub(crate) fn new(chain: &Chain, states: &'a States) -> Self {
        Self {
            chain: chain.clone(),
            states,
            cursor: chain.middlewares.len(),
        }
    }

    pub async fn run(mut self, req: Request) -> Response {
        let states = self.states;

        if self.cursor > 0 {
            self.cursor -= 1;
            let mw: Rc<dyn Middleware> = self.chain.middlewares[self.cursor].clone();
            mw.transform(states, req, self).await
        } else {
            let handler: Rc<dyn Handler> = self.chain.handler.clone();
            handler.call(states, req).await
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

impl Slot {
    fn merge(&mut self, other: Slot) {
        match (self, other) {
            (Slot::Route(this), Slot::Route(other)) => this.merge(other),
            (Slot::Route(_), Slot::NestFallback(_)) => (),
            (this @ Slot::NestFallback(_), route @ Slot::Route(_)) => *this = route,
            (Slot::NestFallback(_), Slot::NestFallback(_)) => {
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
