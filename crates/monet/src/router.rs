#[cfg(test)]
mod tests;
pub(crate) mod url;

use core::panic;
use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    path::Path,
    rc::Rc,
    sync::Arc,
};

use http::Method;

use crate::{
    NEVEL_FAIL, ServeDir,
    handler::{
        Endpoint, IntoEndpoint, IntoMiddleware, Middleware, ResponseFuture,
        middleware::strip_prefix::StripPrefix,
    },
    request::Request,
    response::Response,
    router::url::{NEST_TAIL_PARAM, insert_matched_params},
    state::{Need, StateSet},
};

type RouteId = usize;

/// Routes requests to endpoints.
///
/// Handlers and middlewares get the states they ask for (`&T`) from the worker's [`StateSet`]. The
/// router knows what each of them needs, so [`Router::validate`] can check it all at startup.
#[derive(Debug)]
pub struct Router {
    matcher: matchit::Router<RouteId>,
    id_to_path: HashMap<RouteId, Rc<str>>,
    routes: Vec<Route>,
    fallback: Option<Rc<dyn Endpoint>>,
}

impl Default for Router {
    fn default() -> Self {
        Self {
            matcher: Default::default(),
            id_to_path: Default::default(),
            routes: Default::default(),
            fallback: None,
        }
    }
}

#[derive(Debug)]
pub enum Route {
    MethodRoute(MethodRoute),
    Service(Layers),
}

#[derive(Debug)]
pub struct MethodRoute {
    pub map: HashMap<Method, Layers>,
    pub fallback: Option<Rc<dyn Endpoint>>,
}

impl Default for MethodRoute {
    fn default() -> Self {
        Self {
            map: Default::default(),
            fallback: None,
        }
    }
}

#[derive(Debug)]
pub struct Layers(Rc<RefCell<SharedLayers>>);

// Manual impl: deriving would wrongly require `S: Clone`.
impl Clone for Layers {
    fn clone(&self) -> Self {
        Layers(Rc::clone(&self.0))
    }
}

#[derive(Debug)]
pub struct SharedLayers {
    pub endpoint: Rc<dyn Endpoint>,
    pub middlewares: Vec<Rc<dyn Middleware>>,
}

/// The remaining middlewares + endpoint of a request.
///
/// It carries the worker's [`StateSet`], so `chain.next(req)` forwards them to the next layer.
pub struct Chain<'a> {
    layers: Rc<RefCell<SharedLayers>>,
    states: &'a StateSet,
    cursor: usize,
}

impl std::fmt::Debug for Chain<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chain")
            .field("cursor", &self.cursor)
            .finish()
    }
}

pub fn get<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::GET)
}

pub fn post<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::POST)
}

pub fn connect<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::CONNECT)
}

pub fn head<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::HEAD)
}

pub fn put<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::PUT)
}

pub fn patch<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::PATCH)
}

pub fn delete<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::DELETE)
}

pub fn trace<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::TRACE)
}

pub fn options<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    on(endpoint, Method::OPTIONS)
}

pub fn any<M>(endpoint: impl IntoEndpoint<M>) -> Route {
    let mut mr = MethodRoute::new();
    mr.fallback(endpoint);
    Route::MethodRoute(mr)
}

fn on<M>(endpoint: impl IntoEndpoint<M>, method: Method) -> Route {
    let mut mr = MethodRoute::new();
    mr.register(endpoint.into_endpoint(), method);

    Route::MethodRoute(mr)
}

impl Router {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn dispatch<'a>(&'a self, states: &'a StateSet, mut req: Request) -> ResponseFuture<'a> {
        let path = req.uri().path().to_string();

        let Ok(matched) = self.matcher.at(path.as_str()) else {
            match &self.fallback {
                Some(fallback_handler) => return fallback_handler.call(states, req),
                None => panic!("Path {} not found", path),
            }
        };
        let route_id: RouteId = *matched.value;

        insert_matched_params(&mut req, &matched.params);

        let route = self.routes.get(route_id).expect(NEVEL_FAIL);

        let method = req.method();

        let resp_fut = match route {
            Route::Service(layers) => Chain::new(layers, states).next(req),

            Route::MethodRoute(mr) => match mr.map.get(method) {
                Some(layers) => Chain::new(layers, states).next(req),

                None => {
                    // If no handler for HEAD, try handler for GET instead
                    if method == Method::HEAD
                        && let Some(layers) = mr.map.get(&Method::GET)
                    {
                        Chain::new(layers, states).next(req)
                    } else {
                        // TODO: Add allowed method in 405 response
                        match &mr.fallback {
                            Some(handler) => return handler.call(states, req),
                            None => panic!("No handler for `{}` at Path `{}`", method, path),
                        }
                    }
                }
            },
        };

        Box::pin(resp_fut)
    }

    pub fn at(mut self, path: &str, other: Route) -> Self {
        // find() is O(n) operation, but acceptable because it only runs during launching period
        if let Some((route_id, _)) = self.id_to_path.iter().find(|&(_, v)| **v == *path) {
            self.routes
                .get_mut(*route_id)
                .expect("To never fail when Router::add_route() done correctly")
                .merge(other)
        } else {
            self.add_route(path, other)
        }
        self
    }

    pub fn merge(mut self, other: Self) -> Self {
        // Merge fallback
        match (&self.fallback, &other.fallback) {
            (Some(f), None) | (None, Some(f)) => self.fallback = Some(Rc::clone(f)),
            (None, None) => (),
            (Some(_), Some(_)) => {
                panic!("Cannot merge two `Router`s that both have a fallback")
            }
        }

        for (id, route) in other.routes.into_iter().enumerate() {
            let path = other.id_to_path.get(&id).expect(NEVEL_FAIL);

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

        for (id, route) in other.routes.into_iter().enumerate() {
            let inner_path = other.id_to_path.get(&id).expect(NEVEL_FAIL);

            let new_path = concat_path(prefix, inner_path);
            self = self.at(&new_path, route);
        }

        self
    }

    pub fn serve_dir(self, path: &str, dir: impl AsRef<Path>) -> Self {
        let wildcard_path = format!("{}/{{*{}}}", path.trim_end_matches('/'), NEST_TAIL_PARAM);

        let mut layers = Layers::new(ServeDir::new(dir));
        let stripe_prefix_middleware = Rc::new(StripPrefix(Arc::new(path.to_string())));
        layers.push(stripe_prefix_middleware);
        self.at(&wildcard_path, Route::Service(layers))
    }

    pub fn wrap_by<M>(mut self, mw: impl IntoMiddleware<M>) -> Self {
        let shared: Rc<dyn Middleware> = Rc::new(mw.into_middleware());

        self.routes.iter_mut().for_each(|route| match route {
            Route::MethodRoute(mr) => mr.map.iter_mut().for_each(|(_, layers)| {
                layers.push(Rc::clone(&shared));
            }),
            Route::Service(layers) => {
                layers.push(Rc::clone(&shared));
            }
        });

        self
    }

    pub fn catch<M>(mut self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.fallback = Some(Rc::new(endpoint.into_endpoint()));
        self
    }

    /// Check that `states` has every state that a handler or middleware of this router needs.
    ///
    /// The server calls this before it starts serving, so a missing state is reported at startup,
    /// with the name of everything that needs it, and not when the first request arrives.
    pub fn validate(&self, states: &StateSet) -> Result<(), String> {
        let problems = self.missing(states);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(report_missing(problems, states))
        }
    }

    /// Every state that a handler or middleware needs and `states` lacks, as (what needs it, the
    /// missing state).
    pub(crate) fn missing(&self, states: &StateSet) -> Vec<(String, &'static str)> {
        // Without repeats: a middleware is shared by many routes.
        let mut problems: Vec<(String, &'static str)> = Vec::new();

        let check_endpoint = |problems: &mut Vec<(String, &'static str)>,
                              endpoint: &Rc<dyn Endpoint>| {
            let mut needs = Vec::new();
            endpoint.requires(&mut needs);
            record(problems, states, "handler", endpoint.name(), needs);
        };

        if let Some(fallback) = &self.fallback {
            check_endpoint(&mut problems, fallback);
        }
        for route in &self.routes {
            let mut layers_of_route: Vec<&Layers> = Vec::new();
            match route {
                Route::Service(layers) => layers_of_route.push(layers),
                Route::MethodRoute(mr) => {
                    if let Some(fallback) = &mr.fallback {
                        check_endpoint(&mut problems, fallback);
                    }
                    layers_of_route.extend(mr.map.values());
                }
            }
            for layers in layers_of_route {
                let shared = layers.0.borrow();
                check_endpoint(&mut problems, &shared.endpoint);
                for middleware in &shared.middlewares {
                    let mut needs = Vec::new();
                    middleware.requires(&mut needs);
                    record(
                        &mut problems,
                        states,
                        "middleware",
                        middleware.name(),
                        needs,
                    );
                }
            }
        }

        problems
    }

    fn add_route(&mut self, path: &str, route: Route) {
        let new_route_id = self.routes.len();

        self.matcher.insert(path, new_route_id).expect(NEVEL_FAIL);
        self.routes.push(route);
        self.id_to_path.insert(new_route_id, path.into());
    }
}

impl Layers {
    pub(crate) fn new(endpoint: impl Endpoint) -> Self {
        Layers(Rc::new(RefCell::new(SharedLayers {
            endpoint: Rc::new(endpoint),
            middlewares: Default::default(),
        })))
    }

    pub(crate) fn push(&mut self, m: Rc<dyn Middleware>) {
        self.0.borrow_mut().middlewares.push(m.clone());
    }
}

impl<'a> Chain<'a> {
    pub(crate) fn new(layers: &Layers, states: &'a StateSet) -> Self {
        Self {
            layers: Rc::clone(&layers.0),
            states,
            cursor: layers.0.borrow().middlewares.len(),
        }
    }

    /// Run the rest of the chain: the next middleware, or the endpoint if none are left.
    pub async fn next(mut self, req: Request) -> Response {
        let states = self.states;

        if self.cursor > 0 {
            self.cursor -= 1;
            let mw: Rc<dyn Middleware> = self.layers.borrow().middlewares[self.cursor].clone();
            mw.transform(states, req, self).await
        } else {
            let endpoint: Rc<dyn Endpoint> = self.layers.borrow().endpoint.clone();
            endpoint.call(states, req).await
        }
    }
}

impl Route {
    pub fn head<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::HEAD)
    }

    pub fn get<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::GET)
    }

    pub fn post<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::POST)
    }

    pub fn put<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::PUT)
    }

    pub fn patch<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::PATCH)
    }

    pub fn delete<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::DELETE)
    }

    pub fn connect<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::CONNECT)
    }

    pub fn options<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::OPTIONS)
    }

    pub fn trace<M>(self, endpoint: impl IntoEndpoint<M>) -> Self {
        self.register(endpoint, Method::TRACE)
    }

    pub fn merge(&mut self, other: Route) {
        if let &mut Route::MethodRoute(ref mut this) = self
            && let Route::MethodRoute(ref other) = other
        {
            match (&this.fallback, &other.fallback) {
                (Some(f), None) | (None, Some(f)) => this.fallback = Some(Rc::clone(f)),
                (Some(_), Some(_)) => {
                    panic!("Cannot merge two `Route`s of same path that both have a fallback")
                }
                (None, None) => (),
            }
            other.map.iter().for_each(|(method, chain)| {
                match this.map.entry(method.clone()) {
                    Entry::Vacant(e) => e.insert(chain.clone()),
                    Entry::Occupied(_) => {
                        panic!("Overlapping route. Cannot add two endpoints that both handle `{method}`")
                    }
                };
            });
        }
    }

    pub fn register<M>(mut self, endpoint: impl IntoEndpoint<M>, method: Method) -> Self {
        if let Route::MethodRoute(ref mut mr) = self {
            mr.register(endpoint.into_endpoint(), method);
        }
        self
    }

    pub fn any<M>(mut self, endpoint: impl IntoEndpoint<M>) -> Self {
        if let Route::MethodRoute(ref mut mr) = self {
            mr.fallback = Some(Rc::new(endpoint.into_endpoint()));
        }
        self
    }
}

impl MethodRoute {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn fallback<M>(&mut self, endpoint: impl IntoEndpoint<M>) {
        self.fallback = Some(Rc::new(endpoint.into_endpoint()));
    }

    fn register(&mut self, endpoint: impl Endpoint, method: Method) {
        match self.map.entry(method.clone()) {
            Entry::Vacant(e) => e.insert(Layers::new(endpoint)),
            Entry::Occupied(_) => {
                panic!(
                    "Overlapping method route. Cannot add two methods that both handle `{method}`"
                )
            }
        };
    }
}

fn concat_path(prefix: &str, rest: &str) -> String {
    debug_assert!(prefix.starts_with('/'));
    debug_assert!(rest.starts_with('/'));

    if prefix.ends_with('/') {
        // If prefix ends with /, Remove all leading '/'s in the rest path
        format!("{prefix}{}", rest.trim_start_matches('/'))
    } else if rest == "/" {
        prefix.to_string()
    } else {
        format!("{prefix}{rest}")
    }
}

/// Note every state in `needs` that `states` does not have.
fn record(
    problems: &mut Vec<(String, &'static str)>,
    states: &StateSet,
    kind: &str,
    name: &str,
    needs: Vec<Need>,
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

/// The startup error for missing states: one line for each problem, then the states that exist.
pub(crate) fn report_missing(
    mut problems: Vec<(String, &'static str)>,
    states: &StateSet,
) -> String {
    problems.sort();
    problems.dedup();

    let mut message = String::from("missing state:\n");
    for (who, state) in &problems {
        message.push_str(&format!("  {who} needs the state `{state}`\n"));
    }
    message.push_str(&format!(
        "the states of this worker are: [{}]\nadd the missing ones with `StateSet::new().with(..)`",
        states.names().join(", ")
    ));
    message
}
