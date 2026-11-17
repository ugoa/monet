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
    handler::{Endpoint, Middleware, ResponseFuture, middleware::strip_prefix::StripPrefix},
    request::Request,
    response::Response,
    router::url::{NEST_TAIL_PARAM, insert_matched_params},
};

type RouteId = usize;

/// Routes requests to endpoints. `S` is the per-worker application state that handlers
/// and middlewares receive as `&S`; use `Router<()>` for stateless apps.
#[derive(Debug)]
pub struct Router<S: 'static> {
    matcher: matchit::Router<RouteId>,
    id_to_path: HashMap<RouteId, Rc<str>>,
    routes: Vec<Route<S>>,
    fallback: Option<Rc<dyn Endpoint<S>>>,
}

impl<S: 'static> Default for Router<S> {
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
pub enum Route<S: 'static> {
    MethodRoute(MethodRoute<S>),
    Service(Layers<S>),
}

#[derive(Debug)]
pub struct MethodRoute<S: 'static> {
    pub map: HashMap<Method, Layers<S>>,
    pub fallback: Option<Rc<dyn Endpoint<S>>>,
}

impl<S: 'static> Default for MethodRoute<S> {
    fn default() -> Self {
        Self {
            map: Default::default(),
            fallback: None,
        }
    }
}

#[derive(Debug)]
pub struct Layers<S: 'static>(Rc<RefCell<SharedLayers<S>>>);

// Manual impl: deriving would wrongly require `S: Clone`.
impl<S: 'static> Clone for Layers<S> {
    fn clone(&self) -> Self {
        Layers(Rc::clone(&self.0))
    }
}

#[derive(Debug)]
pub struct SharedLayers<S: 'static> {
    pub endpoint: Rc<dyn Endpoint<S>>,
    pub middlewares: Vec<Rc<dyn Middleware<S>>>,
}

/// The remaining middlewares + endpoint of a request. Carries the borrowed worker state so
/// that `chain.next(req)` forwards it automatically.
pub struct Chain<'a, S: 'static> {
    handlers: Rc<RefCell<SharedLayers<S>>>,
    state: &'a S,
    cursor: isize,
}

impl<S: 'static> std::fmt::Debug for Chain<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chain")
            .field("cursor", &self.cursor)
            .finish()
    }
}

pub fn get<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::GET)
}

pub fn post<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::POST)
}

pub fn connect<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::CONNECT)
}

pub fn head<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::HEAD)
}

pub fn put<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::PUT)
}

pub fn patch<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::PATCH)
}

pub fn delete<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::DELETE)
}

pub fn trace<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::TRACE)
}

pub fn options<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    on(endpoint, Method::OPTIONS)
}

pub fn any<S: 'static>(endpoint: impl Endpoint<S>) -> Route<S> {
    let mut mr = MethodRoute::new();
    mr.fallback(endpoint);
    Route::MethodRoute(mr)
}

fn on<S: 'static>(endpoint: impl Endpoint<S>, method: Method) -> Route<S> {
    let mut mr = MethodRoute::new();
    mr.register(endpoint, method);

    Route::MethodRoute(mr)
}

impl<S: 'static> Router<S> {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn dispatch<'a>(&'a self, state: &'a S, mut req: Request) -> ResponseFuture<'a> {
        let path = req.uri().path().to_string();

        let Ok(matched) = self.matcher.at(path.as_str()) else {
            match &self.fallback {
                Some(fallback_handler) => return fallback_handler.call(state, req),
                None => panic!("Path {} not found", path),
            }
        };
        let route_id: RouteId = *matched.value;

        insert_matched_params(&mut req, &matched.params);

        let route = self.routes.get(route_id).expect(NEVEL_FAIL);

        let method = req.method();

        let resp_fut = match route {
            Route::Service(layers) => Chain::new(layers, state).next(req),

            Route::MethodRoute(mr) => match mr.map.get(method) {
                Some(layers) => Chain::new(layers, state).next(req),

                None => {
                    // If no handler for HEAD, try handler for GET instead
                    if method == Method::HEAD
                        && let Some(layers) = mr.map.get(&Method::GET)
                    {
                        Chain::new(layers, state).next(req)
                    } else {
                        // TODO: Add allowed method in 405 response
                        match &mr.fallback {
                            Some(handler) => return handler.call(state, req),
                            None => panic!("No handler for `{}` at Path `{}`", method, path),
                        }
                    }
                }
            },
        };

        Box::pin(resp_fut)
    }

    pub fn at(mut self, path: &str, other: Route<S>) -> Self {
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

    pub fn wrap_by(mut self, mw: impl Middleware<S>) -> Self {
        let shared: Rc<dyn Middleware<S>> = Rc::new(mw);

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

    pub fn catch(mut self, endpoint: impl Endpoint<S>) -> Self {
        self.fallback = Some(Rc::new(endpoint));
        self
    }

    fn add_route(&mut self, path: &str, route: Route<S>) {
        let new_route_id = self.routes.len();

        self.matcher.insert(path, new_route_id).expect(NEVEL_FAIL);
        self.routes.push(route);
        self.id_to_path.insert(new_route_id, path.into());
    }
}

impl<S: 'static> Layers<S> {
    pub(crate) fn new(endpoint: impl Endpoint<S>) -> Self {
        Layers(Rc::new(RefCell::new(SharedLayers {
            endpoint: Rc::new(endpoint),
            middlewares: Default::default(),
        })))
    }

    pub(crate) fn push(&mut self, m: Rc<dyn Middleware<S>>) {
        self.0.borrow_mut().middlewares.push(m.clone());
    }
}

impl<'a, S: 'static> Chain<'a, S> {
    pub(crate) fn new(layers: &Layers<S>, state: &'a S) -> Self {
        Self {
            handlers: Rc::clone(&layers.0),
            state,
            cursor: layers.0.borrow().middlewares.len() as isize,
        }
    }

    /// The worker state, same as the `&S` the current middleware received.
    pub fn state(&self) -> &'a S {
        self.state
    }

    pub async fn next(mut self, req: Request) -> Response {
        self.cursor -= 1;
        let state = self.state;

        if self.cursor >= 0 {
            let mw: Rc<dyn Middleware<S>> = self
                .handlers
                .borrow()
                .middlewares
                .get(self.cursor as usize)
                .expect("shall have no out-of-bound error")
                .clone();
            mw.transform(state, req, self).await
        } else {
            let endpoint: Rc<dyn Endpoint<S>> = self.handlers.borrow().endpoint.clone();
            endpoint.call(state, req).await
        }
    }
}

impl<S: 'static> Route<S> {
    pub fn head(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::HEAD)
    }

    pub fn get(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::GET)
    }

    pub fn post(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::POST)
    }

    pub fn put(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::PUT)
    }

    pub fn patch(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::PATCH)
    }

    pub fn delete(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::DELETE)
    }

    pub fn connect(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::CONNECT)
    }

    pub fn options(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::OPTIONS)
    }

    pub fn trace(self, endpoint: impl Endpoint<S>) -> Self {
        self.register(endpoint, Method::TRACE)
    }

    pub fn merge(&mut self, other: Route<S>) {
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

    pub fn register(mut self, endpoint: impl Endpoint<S>, method: Method) -> Self {
        if let Route::MethodRoute(ref mut mr) = self {
            mr.register(endpoint, method);
        }
        self
    }

    pub fn any(mut self, endpoint: impl Endpoint<S>) -> Self {
        if let Route::MethodRoute(ref mut mr) = self {
            mr.fallback = Some(Rc::new(endpoint));
        }
        self
    }
}

impl<S: 'static> MethodRoute<S> {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn fallback(&mut self, endpoint: impl Endpoint<S>) {
        self.fallback = Some(Rc::new(endpoint));
    }

    fn register(&mut self, endpoint: impl Endpoint<S>, method: Method) {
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
