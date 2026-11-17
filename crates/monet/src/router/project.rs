//! Re-targeting a router at a different state type by *borrowing* a part of the state.
//!
//! A module of an app (auth, admin, ...) can be written against its own small state:
//!
//! ```ignore
//! fn auth_router() -> Router<AuthState> { .. }          // handlers take `&AuthState`
//!
//! Router::new()
//!     .nest_with("/auth", auth_router(), |app: &AppState| &app.auth)
//! ```
//!
//! The same works for a single middleware, e.g. one from a third-party plugin crate that keeps
//! its data in its own state type `T`:
//!
//! ```ignore
//! Router::new()
//!     .wrap_by_with(plugin::count_visits, |app: &AppState| &app.visits)
//! ```
//!
//! The projection is a plain `&S -> &T` borrow, so nothing is cloned. Each endpoint and
//! middleware of the sub-router is wrapped in a small adapter that applies the projection
//! before delegating, which costs one extra indirect call per layer per request.

use std::{cell::RefCell, marker::PhantomData, rc::Rc};

use super::{Layers, MethodRoute, Route, Router, SharedLayers};
use crate::{
    Chain, Request,
    handler::{Endpoint, IntoMiddleware, Middleware, ResponseFuture},
};

struct ProjectedEndpoint<S, T: 'static, P> {
    inner: Rc<dyn Endpoint<T>>,
    project: Rc<P>,
    _state: PhantomData<fn(&S)>,
}

impl<S, T, P> Endpoint<S> for ProjectedEndpoint<S, T, P>
where
    S: 'static,
    T: 'static,
    P: Fn(&S) -> &T + 'static,
{
    fn call<'a>(&'a self, state: &'a S, req: Request) -> ResponseFuture<'a> {
        self.inner.call((self.project)(state), req)
    }

    fn name(&self) -> &str {
        self.inner.name()
    }
}

struct ProjectedMiddleware<S, T: 'static, P> {
    inner: Rc<dyn Middleware<T>>,
    project: Rc<P>,
    _state: PhantomData<fn(&S)>,
}

impl<S, T, P> Middleware<S> for ProjectedMiddleware<S, T, P>
where
    S: 'static,
    T: 'static,
    P: Fn(&S) -> &T + 'static,
{
    fn transform<'a>(&'a self, state: &'a S, req: Request, chain: Chain<'a>) -> ResponseFuture<'a> {
        // `chain` stays untouched: it was built from the *outer* router, whose remaining
        // layers are all projected too, so it keeps carrying (and expecting) `&S`.
        self.inner.transform((self.project)(state), req, chain)
    }

    fn name(&self) -> &str {
        self.inner.name()
    }
}

fn project_endpoint<S, T, P>(inner: &Rc<dyn Endpoint<T>>, project: &Rc<P>) -> Rc<dyn Endpoint<S>>
where
    S: 'static,
    T: 'static,
    P: Fn(&S) -> &T + 'static,
{
    Rc::new(ProjectedEndpoint {
        inner: Rc::clone(inner),
        project: Rc::clone(project),
        _state: PhantomData,
    })
}

fn project_layers<S, T, P>(layers: &Layers<T>, project: &Rc<P>) -> Layers<S>
where
    S: 'static,
    T: 'static,
    P: Fn(&S) -> &T + 'static,
{
    let shared = layers.0.borrow();

    let middlewares = shared
        .middlewares
        .iter()
        .map(|mw| {
            Rc::new(ProjectedMiddleware {
                inner: Rc::clone(mw),
                project: Rc::clone(project),
                _state: PhantomData,
            }) as Rc<dyn Middleware<S>>
        })
        .collect();

    Layers(Rc::new(RefCell::new(SharedLayers {
        endpoint: project_endpoint(&shared.endpoint, project),
        middlewares,
    })))
}

fn project_route<S, T, P>(route: Route<T>, project: &Rc<P>) -> Route<S>
where
    S: 'static,
    T: 'static,
    P: Fn(&S) -> &T + 'static,
{
    match route {
        Route::Service(layers) => Route::Service(project_layers(&layers, project)),
        Route::MethodRoute(mr) => Route::MethodRoute(MethodRoute {
            map: mr
                .map
                .iter()
                .map(|(method, layers)| (method.clone(), project_layers(layers, project)))
                .collect(),
            fallback: mr.fallback.as_ref().map(|f| project_endpoint(f, project)),
        }),
    }
}

impl<T: 'static> Router<T> {
    /// Turn this `Router<T>` into a `Router<S>` by projecting the outer state onto the part
    /// this router needs: handlers and middlewares keep receiving `&T`, borrowed from `&S`.
    ///
    /// ```ignore
    /// let auth: Router<AuthState> = auth_router();
    /// let app: Router<AppState> = auth.map_state(|app: &AppState| &app.auth);
    /// ```
    pub fn map_state<S, P>(self, project: P) -> Router<S>
    where
        S: 'static,
        P: Fn(&S) -> &T + 'static,
    {
        let project = Rc::new(project);

        Router {
            // Routes keep their index, so the path matcher can be reused as is.
            matcher: self.matcher,
            id_to_path: self.id_to_path,
            routes: self
                .routes
                .into_iter()
                .map(|route| project_route(route, &project))
                .collect(),
            fallback: self
                .fallback
                .as_ref()
                .map(|f| project_endpoint(f, &project)),
        }
    }
}

impl<S: 'static> Router<S> {
    /// Like [`Router::nest`], for a sub-router with its own state type `T` that is borrowed
    /// out of this router's state by `project`.
    pub fn nest_with<T, P>(self, prefix: &str, other: Router<T>, project: P) -> Self
    where
        T: 'static,
        P: Fn(&S) -> &T + 'static,
    {
        self.nest(prefix, other.map_state(project))
    }

    /// Like [`Router::merge`], for a router with its own state type `T` that is borrowed
    /// out of this router's state by `project`.
    pub fn merge_with<T, P>(self, other: Router<T>, project: P) -> Self
    where
        T: 'static,
        P: Fn(&S) -> &T + 'static,
    {
        self.merge(other.map_state(project))
    }

    /// Like [`Router::wrap_by`], for a middleware that is written against its own state type
    /// `T`, for example a middleware from a plugin crate. `project` borrows that `T` out of this
    /// router's state, and the middleware receives it as its `&T`.
    ///
    /// The middleware may be an `async fn(Request, Chain)`, an `async fn(Request, &T, Chain)`, or
    /// a type that implements `Middleware<T>`.
    ///
    /// ```ignore
    /// // plugin crate: it owns `VisitState`, and knows nothing about your app
    /// pub async fn count_visits(req: Request, visits: &VisitState, chain: Chain<'_>) -> Response { .. }
    ///
    /// // your app: keep the plugin's state in a field, and lend it to the plugin
    /// router.wrap_by_with(count_visits, |app: &AppState| &app.visits)
    /// ```
    pub fn wrap_by_with<T, M, P>(self, mw: impl IntoMiddleware<T, M>, project: P) -> Self
    where
        T: 'static,
        P: Fn(&S) -> &T + 'static,
    {
        self.wrap_by(ProjectedMiddleware {
            inner: Rc::new(mw.into_middleware()),
            project: Rc::new(project),
            _state: PhantomData,
        })
    }
}
