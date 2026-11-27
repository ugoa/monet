#[cfg(test)]
mod tests;
pub(crate) mod url;

use core::panic;
use std::{
    cell::RefCell,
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
    router::url::{FALLBACK_PARAM_WILDCARD, NEST_TAIL_PARAM_WILDCARD, insert_matched_params},
    state::{StateMetadata, States},
};

type RouteId = usize;

#[derive(Debug, Default)]
pub struct Router {
    matcher: matchit::Router<RouteId>,
    id_to_path: HashMap<RouteId, Rc<str>>,
    routes: Vec<Route>,
    fallback: Option<Rc<dyn Handler>>,
    // Set when `serve_dir("/", ..)` registered the `/` route, so that `nest` can map it to both
    // `prefix` and `prefix/`.
    serve_dir_at_root: bool,
}

#[derive(Debug)]
pub enum Route {
    MethodRoute(MethodRoute),
    Service(Layers),
    FallBack(Rc<dyn Handler>),
}

#[derive(Debug, Default)]
pub struct MethodRoute {
    pub map: HashMap<Method, Layers>,
    pub method_fallback: Option<Rc<dyn Handler>>,
    /// The middlewares wrapped around the whole route. A request for a method that the route
    /// doesn't handle runs through them on its way to the method fallback or the `405`, so that
    /// a middleware such as `Cors` can answer it.
    pub middlewares: Vec<Rc<dyn Middleware>>,
}

#[derive(Debug)]
pub struct Layers(Rc<RefCell<SharedLayers>>);

impl Clone for Layers {
    fn clone(&self) -> Self {
        Layers(Rc::clone(&self.0))
    }
}

#[derive(Debug)]
pub struct SharedLayers {
    pub handler: Rc<dyn Handler>,
    pub middlewares: Vec<Rc<dyn Middleware>>,
}

pub struct Next<'a> {
    layers: Rc<RefCell<SharedLayers>>,
    states: &'a States,
    cursor: usize,
}

impl std::fmt::Debug for Next<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Next")
            .field("cursor", &self.cursor)
            .finish()
    }
}

pub fn get<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::GET)
}

pub fn post<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::POST)
}

pub fn connect<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::CONNECT)
}

pub fn head<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::HEAD)
}

pub fn put<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::PUT)
}

pub fn patch<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::PATCH)
}

pub fn delete<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::DELETE)
}

pub fn trace<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::TRACE)
}

pub fn options<M>(handler: impl IntoHandler<M>) -> Route {
    on(handler, Method::OPTIONS)
}

pub fn fallback<M>(handler: impl IntoHandler<M>) -> Route {
    let mut mr = MethodRoute::new();
    mr.fallback(handler);
    Route::MethodRoute(mr)
}

fn on<M>(handler: impl IntoHandler<M>, method: Method) -> Route {
    let mut mr = MethodRoute::new();
    mr.register(handler.into_handler(), method);

    Route::MethodRoute(mr)
}

impl Router {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn dispatch<'a>(&'a self, states: &'a States, mut req: Request) -> ResponseFut<'a> {
        let path = req.uri().path().to_string();

        let Ok(matched) = self.matcher.at(path.as_str()) else {
            return match &self.fallback {
                Some(h) => h.call(states, req),
                None => Box::pin(ready(StatusCode::NOT_FOUND.into_response())),
            };
        };
        let route_id: RouteId = *matched.value;

        insert_matched_params(&mut req, &matched.params);

        let route = self.routes.get(route_id).expect(NEVER_FAIL);

        let method = req.method();

        let resp_fut = match route {
            Route::MethodRoute(mr) => match mr.map.get(method) {
                Some(layers) => Next::new(layers, states).run(req),
                None => {
                    if method == Method::HEAD
                        && let Some(layers) = mr.map.get(&Method::GET)
                    {
                        Next::new(layers, states).run(req)
                    } else {
                        let unhandled: Rc<dyn Handler> = match &mr.method_fallback {
                            Some(fallback) => Rc::clone(fallback),
                            None => Rc::new(MethodNotAllowed(mr.allow())),
                        };
                        let layers = Layers(Rc::new(RefCell::new(SharedLayers {
                            handler: unhandled,
                            middlewares: mr.middlewares.clone(),
                        })));
                        return Box::pin(Next::new(&layers, states).run(req));
                    }
                }
            },
            Route::Service(layers) => Next::new(layers, states).run(req),
            Route::FallBack(h) => return h.call(states, req),
        };

        Box::pin(resp_fut)
    }

    pub fn at(mut self, path: &str, other: Route) -> Self {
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
                        (_, Route::FallBack(_)) => (),
                        // (/{*fallback_wildcard}, /{id})
                        //      -> real route replace fallback
                        (Route::FallBack(_), _) => {
                            self.matcher.remove(existing_path);
                            self.matcher
                                .insert(path, existing_route_id)
                                // fallback is removed, but /{id} could still conflict with pre-added /{name}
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
        match (&self.fallback, &other.fallback) {
            (Some(f), None) | (None, Some(f)) => self.fallback = Some(Rc::clone(f)),
            (None, None) => (),
            (Some(_), Some(_)) => {
                panic!("Cannot merge two `Router`s that both have a fallback")
            }
        }
        self.serve_dir_at_root |= other.serve_dir_at_root;

        for (id, route) in other.routes.into_iter().enumerate() {
            let path = other.id_to_path.get(&id).expect(NEVER_FAIL);

            self = self.at(path, route);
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
        if let Some(handler) = other.fallback {
            let base = prefix.trim_end_matches('/');
            let paths = [
                base.to_string(),
                format!("{base}/"),
                format!("{base}{FALLBACK_PARAM_WILDCARD}"),
            ];
            for path in paths {
                self = self.at(&path, Route::FallBack(Rc::clone(&handler)));
            }
        }

        for (id, route) in other.routes.into_iter().enumerate() {
            let inner_path = other.id_to_path.get(&id).expect(NEVER_FAIL);

            // A directory mounted at the inner root must answer at both `/app` and `/app/`:
            // ServeDir redirects the first to the second and serves the index at the second.
            if other.serve_dir_at_root && &**inner_path == "/" {
                let prefix = prefix.trim_end_matches('/');
                self = self.at(&format!("{prefix}/"), route.deep_clone());
                self = self.at(prefix, route);
                continue;
            }

            let new_path = concat_path(prefix, inner_path);
            self = self.at(&new_path, route);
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

        self.routes.iter_mut().for_each(|route| match route {
            Route::MethodRoute(mr) => {
                mr.map.iter_mut().for_each(|(_, layers)| {
                    layers.push(Rc::clone(&mw));
                });
                mr.middlewares.push(Rc::clone(&mw));
            }
            Route::Service(layers) => {
                layers.push(Rc::clone(&mw));
            }
            Route::FallBack(_) => (),
        });

        self
    }

    pub fn fallback<M>(mut self, handler: impl IntoHandler<M>) -> Self {
        assert!(
            self.fallback.is_none(),
            "A `Router` can have only one fallback"
        );

        self.fallback = Some(Rc::new(handler.into_handler()));
        self
    }

    pub fn validate(&self, states: &States) -> Result<(), String> {
        let problems = self.missing(states);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(report_missing(problems, states))
        }
    }

    pub(crate) fn missing(&self, states: &States) -> Vec<(String, &'static str)> {
        let mut problems: Vec<(String, &'static str)> = Vec::new();

        let check_handler = |problems: &mut Vec<(String, &'static str)>,
                             handler: &Rc<dyn Handler>| {
            let mut needs = Vec::new();
            handler.need(&mut needs);
            record(problems, states, "handler", handler.name(), needs);
        };
        let check_middleware = |problems: &mut Vec<(String, &'static str)>,
                                middleware: &Rc<dyn Middleware>| {
            let mut needs = Vec::new();
            middleware.need(&mut needs);
            record(problems, states, "middleware", middleware.name(), needs);
        };

        if let Some(fallback) = &self.fallback {
            check_handler(&mut problems, fallback);
        }
        for route in &self.routes {
            let mut layers_of_route: Vec<&Layers> = Vec::new();
            match route {
                Route::Service(layers) => layers_of_route.push(layers),
                Route::FallBack(handler) => check_handler(&mut problems, handler),
                Route::MethodRoute(mr) => {
                    if let Some(fallback) = &mr.method_fallback {
                        check_handler(&mut problems, fallback);
                    }
                    layers_of_route.extend(mr.map.values());
                    // These run for unhandled methods, also on a route with no methods of its own.
                    mr.middlewares
                        .iter()
                        .for_each(|mw| check_middleware(&mut problems, mw));
                }
            }
            for layers in layers_of_route {
                let shared = layers.0.borrow();
                check_handler(&mut problems, &shared.handler);
                shared
                    .middlewares
                    .iter()
                    .for_each(|mw| check_middleware(&mut problems, mw));
            }
        }

        problems
    }

    fn route_id(&self, path: &str) -> Option<RouteId> {
        self.id_to_path
            .iter()
            .find(|&(_, v)| **v == *path)
            .map(|(id, _)| *id)
    }
}

impl Layers {
    pub(crate) fn new(handler: impl Handler) -> Self {
        Layers(Rc::new(RefCell::new(SharedLayers {
            handler: Rc::new(handler),
            middlewares: Default::default(),
        })))
    }

    pub(crate) fn push(&mut self, m: Rc<dyn Middleware>) {
        self.0.borrow_mut().middlewares.push(m.clone());
    }
}

impl<'a> Next<'a> {
    pub(crate) fn new(layers: &Layers, states: &'a States) -> Self {
        Self {
            layers: Rc::clone(&layers.0),
            states,
            cursor: layers.0.borrow().middlewares.len(),
        }
    }

    pub async fn run(mut self, req: Request) -> Response {
        let states = self.states;

        if self.cursor > 0 {
            self.cursor -= 1;
            let mw: Rc<dyn Middleware> = self.layers.borrow().middlewares[self.cursor].clone();
            mw.transform(states, req, self).await
        } else {
            let handler: Rc<dyn Handler> = self.layers.borrow().handler.clone();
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

    pub fn merge(&mut self, other: Route) {
        match (&self, &other) {
            (Route::FallBack(_), Route::FallBack(_)) => {
                panic!("Cannot merge two Routers that both have fallbacks")
            }
            (Route::FallBack(_), _) => *self = other,
            _ => {
                if let &mut Route::MethodRoute(ref mut this) = self
                    && let Route::MethodRoute(ref other) = other
                {
                    match (&this.method_fallback, &other.method_fallback) {
                        (Some(_), Some(_)) => {
                            panic!("Cannot merge two Routes on same path that both have a fallback")
                        }
                        (None, None) => (),
                        (Some(f), None) | (None, Some(f)) => {
                            this.method_fallback = Some(Rc::clone(f))
                        }
                    }
                    this.merge_middlewares(other);
                    other.map.iter().for_each(|(method, chain)| {
                        match this.map.entry(method.clone()) {
                            Entry::Vacant(e) => e.insert(chain.clone()),
                            Entry::Occupied(_) => {
                                panic!("Cannot add two handlers that both handle `{method}`")
                            }
                        };
                    });
                }
            }
        }
    }

    pub fn register<M>(mut self, handler: impl IntoHandler<M>, method: Method) -> Self {
        if let Route::MethodRoute(ref mut mr) = self {
            mr.register(handler.into_handler(), method);
        }
        self
    }

    pub fn fallback<M>(mut self, handler: impl IntoHandler<M>) -> Self {
        if let Route::MethodRoute(ref mut mr) = self {
            mr.method_fallback = Some(Rc::new(handler.into_handler()));
        }
        self
    }
}

impl Route {
    // Copies the layers instead of sharing them, so that a later `wrap` adds its middleware to
    // each copy once.
    fn deep_clone(&self) -> Self {
        match self {
            Route::MethodRoute(mr) => Route::MethodRoute(MethodRoute {
                map: mr
                    .map
                    .iter()
                    .map(|(method, layers)| (method.clone(), layers.deep_clone()))
                    .collect(),
                method_fallback: mr.method_fallback.clone(),
                middlewares: mr.middlewares.clone(),
            }),
            Route::Service(layers) => Route::Service(layers.deep_clone()),
            Route::FallBack(handler) => Route::FallBack(Rc::clone(handler)),
        }
    }
}

impl Layers {
    fn deep_clone(&self) -> Self {
        let shared = self.0.borrow();
        Layers(Rc::new(RefCell::new(SharedLayers {
            handler: Rc::clone(&shared.handler),
            middlewares: shared.middlewares.clone(),
        })))
    }
}

impl MethodRoute {
    pub fn new() -> Self {
        Default::default()
    }

    fn allow(&self) -> HeaderValue {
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
        HeaderValue::from_str(&methods.join(", ")).expect(NEVER_FAIL)
    }

    pub fn fallback<M>(&mut self, handler: impl IntoHandler<M>) {
        self.method_fallback = Some(Rc::new(handler.into_handler()));
    }

    /// An unhandled method runs only the middlewares that both routes were wrapped in. A
    /// middleware wrapped around just one of them stays with that route's own methods, and a
    /// `wrap` around the merged router covers unhandled methods again. A route with no methods
    /// and no fallback has nothing to keep, so the other's middlewares stay.
    fn merge_middlewares(&mut self, other: &MethodRoute) {
        let is_empty = |mr: &MethodRoute| mr.map.is_empty() && mr.method_fallback.is_none();
        if is_empty(other) {
            return;
        }
        if is_empty(self) {
            self.middlewares = other.middlewares.clone();
            return;
        }
        self.middlewares
            .retain(|mw| other.middlewares.iter().any(|o| Rc::ptr_eq(mw, o)));
    }

    fn register(&mut self, handler: impl Handler, method: Method) {
        match self.map.entry(method.clone()) {
            Entry::Vacant(e) => e.insert(Layers::new(handler)),
            Entry::Occupied(_) => {
                panic!(
                    "Overlapping method route. Cannot add two methods that both handle `{method}`"
                )
            }
        };
    }
}

/// Answers a method that a route doesn't handle, listing the ones it does.
#[derive(Debug)]
struct MethodNotAllowed(HeaderValue);

impl Handler for MethodNotAllowed {
    fn call<'a>(&'a self, _states: &'a States, _req: Request) -> ResponseFut<'a> {
        Box::pin(ready(method_not_allowed(self.0.clone())))
    }
}

pub(crate) fn method_not_allowed(allow: HeaderValue) -> Response {
    let mut response = StatusCode::METHOD_NOT_ALLOWED.into_response();
    response.headers_mut().insert(header::ALLOW, allow);
    response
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

fn record(
    problems: &mut Vec<(String, &'static str)>,
    states: &States,
    kind: &str,
    name: &str,
    needs: Vec<StateMetadata>,
) {
    for need in needs {
        if !states.contains_id(need.id) {
            let problem = (format!("{kind} `{name}`"), need.name);
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
    }
}

pub(crate) fn report_missing(mut problems: Vec<(String, &'static str)>, states: &States) -> String {
    problems.sort();
    problems.dedup();

    let mut message = String::from("missing state:\n");
    for (who, state) in &problems {
        message.push_str(&format!("  {who} needs the state `{state}`\n"));
    }
    message.push_str(&format!(
        "the states of this worker are: [{}]\nadd the missing ones with `States::new().add(..)`",
        states.names().join(", ")
    ));
    message
}
