pub mod endpoint;
pub mod middleware;

use std::pin::Pin;

use crate::{
    request::Request,
    response::{IntoResponse, Response},
    router::Chain,
};

/// A boxed, non-`Send` response future borrowing from the handler and the worker state.
pub type ResponseFuture<'a> = Pin<Box<dyn Future<Output = Response> + 'a>>;

/// A step in the request pipeline that may inspect/modify the request and the response.
///
/// `S` is the per-worker application state. It is borrowed (never cloned) for the
/// duration of the request, so interior mutability (`Cell`/`RefCell`) is all a handler
/// needs to mutate it.
pub trait Middleware<S: 'static>: 'static {
    #[must_use]
    fn transform<'a>(
        &'a self,
        state: &'a S,
        request: Request,
        chain: Chain<'a>,
    ) -> ResponseFuture<'a>;

    fn name(&self) -> &str {
        std::any::type_name::<Self>()
    }
}

impl<S: 'static> std::fmt::Debug for dyn Middleware<S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Middleware: {{{}}}", self.name())
    }
}

/// The terminal handler of a route.
pub trait Endpoint<S: 'static>: 'static {
    fn call<'a>(&'a self, state: &'a S, req: Request) -> ResponseFuture<'a>;

    fn name(&self) -> &str {
        std::any::type_name::<Self>()
    }
}

impl<S: 'static> std::fmt::Debug for dyn Endpoint<S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Endpoint: {{{}}}", self.name())
    }
}

// ---------------------------------------------------------------------------------------
// Closure / `async fn` support.
//
// Endpoints may take the request, the worker state, both (in that order), or neither:
//
//     async fn a(req: Request) -> ..                     // request only
//     async fn b(req: Request, app: &AppState) -> ..     // request and state
//     async fn c(app: &AppState) -> ..                   // state only
//     async fn d() -> ..                                 // nothing
//
// Middlewares always take the request (they need it for `chain.next(req)`), and optionally
// the state: `(Request, Chain)` or `(Request, &S, Chain)`.
//
// These can't all be blanket-implemented for `Endpoint<S>` directly (the impls would overlap), so
// registration goes through `IntoEndpoint<S, M>` / `IntoMiddleware<S, M>`, where the marker `M`
// disambiguates the impls. `M` is always inferred; users never name it, so all of this
// machinery is `#[doc(hidden)]` and not re-exported from the crate root.
// ---------------------------------------------------------------------------------------

/// Marker: `async fn(Request, &S)` / `async fn(Request, &S, Chain)`.
#[doc(hidden)]
pub struct WithState;
/// Marker: `async fn(Request)` / `async fn(Request, Chain<S>)`.
#[doc(hidden)]
pub struct NoState;
/// Marker: `async fn(&S)`, an endpoint that takes the state but not the request.
#[doc(hidden)]
pub struct StateOnly;
/// Marker: `async fn()`, an endpoint that takes neither the request nor the state.
#[doc(hidden)]
pub struct NoArgs;
/// Marker: a hand-written type that implements [`Endpoint`] / [`Middleware`] itself.
#[doc(hidden)]
pub struct Custom;

/// Anything that can be registered as a route's endpoint.
#[doc(hidden)]
pub trait IntoEndpoint<S: 'static, M>: 'static {
    type Endpoint: Endpoint<S>;

    fn into_endpoint(self) -> Self::Endpoint;
}

/// Anything that can be registered as a middleware.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a middleware for a router with state `{S}`",
    label = "not a middleware for state `{S}`",
    note = "a middleware is `async fn(Request, Chain)`, `async fn(Request, &State, Chain)`, or a type that implements `Middleware<State>`",
    note = "if it was written for its own state type `T` (e.g. in a plugin), use `Router::wrap_by_with(mw, |state: &{S}| &state.field)`",
    note = "if it needs a trait on your state, implement that trait for `{S}`"
)]
pub trait IntoMiddleware<S: 'static, M>: 'static {
    type Middleware: Middleware<S>;

    fn into_middleware(self) -> Self::Middleware;
}

impl<S: 'static, E: Endpoint<S>> IntoEndpoint<S, Custom> for E {
    type Endpoint = E;

    fn into_endpoint(self) -> E {
        self
    }
}

impl<S: 'static, M: Middleware<S>> IntoMiddleware<S, Custom> for M {
    type Middleware = M;

    fn into_middleware(self) -> M {
        self
    }
}

/// Adapter for `AsyncFn(Request, &S)` endpoints.
#[doc(hidden)]
pub struct StatefulFn<F>(F);

impl<S, F, Resp> Endpoint<S> for StatefulFn<F>
where
    S: 'static,
    F: 'static + AsyncFn(Request, &S) -> Resp,
    Resp: IntoResponse,
{
    fn call<'a>(&'a self, state: &'a S, req: Request) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)(req, state).await.into_response() })
    }

    fn name(&self) -> &str {
        std::any::type_name::<F>()
    }
}

impl<S, F, Resp> IntoEndpoint<S, WithState> for F
where
    S: 'static,
    F: 'static + AsyncFn(Request, &S) -> Resp,
    Resp: IntoResponse,
{
    type Endpoint = StatefulFn<F>;

    fn into_endpoint(self) -> StatefulFn<F> {
        StatefulFn(self)
    }
}

/// Adapter for `AsyncFn(Request)` endpoints.
#[doc(hidden)]
pub struct StatelessFn<F>(F);

impl<S, F, Resp> Endpoint<S> for StatelessFn<F>
where
    S: 'static,
    F: 'static + AsyncFn(Request) -> Resp,
    Resp: IntoResponse,
{
    fn call<'a>(&'a self, _state: &'a S, req: Request) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)(req).await.into_response() })
    }

    fn name(&self) -> &str {
        std::any::type_name::<F>()
    }
}

impl<S, F, Resp> IntoEndpoint<S, NoState> for F
where
    S: 'static,
    F: 'static + AsyncFn(Request) -> Resp,
    Resp: IntoResponse,
{
    type Endpoint = StatelessFn<F>;

    fn into_endpoint(self) -> StatelessFn<F> {
        StatelessFn(self)
    }
}

/// Adapter for `AsyncFn(&S)` endpoints.
#[doc(hidden)]
pub struct StateOnlyFn<F>(F);

impl<S, F, Resp> Endpoint<S> for StateOnlyFn<F>
where
    S: 'static,
    F: 'static + AsyncFn(&S) -> Resp,
    Resp: IntoResponse,
{
    fn call<'a>(&'a self, state: &'a S, _req: Request) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)(state).await.into_response() })
    }

    fn name(&self) -> &str {
        std::any::type_name::<F>()
    }
}

impl<S, F, Resp> IntoEndpoint<S, StateOnly> for F
where
    S: 'static,
    F: 'static + AsyncFn(&S) -> Resp,
    Resp: IntoResponse,
{
    type Endpoint = StateOnlyFn<F>;

    fn into_endpoint(self) -> StateOnlyFn<F> {
        StateOnlyFn(self)
    }
}

/// Adapter for `AsyncFn()` endpoints.
#[doc(hidden)]
pub struct NoArgsFn<F>(F);

impl<S, F, Resp> Endpoint<S> for NoArgsFn<F>
where
    S: 'static,
    F: 'static + AsyncFn() -> Resp,
    Resp: IntoResponse,
{
    fn call<'a>(&'a self, _state: &'a S, _req: Request) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)().await.into_response() })
    }

    fn name(&self) -> &str {
        std::any::type_name::<F>()
    }
}

impl<S, F, Resp> IntoEndpoint<S, NoArgs> for F
where
    S: 'static,
    F: 'static + AsyncFn() -> Resp,
    Resp: IntoResponse,
{
    type Endpoint = NoArgsFn<F>;

    fn into_endpoint(self) -> NoArgsFn<F> {
        NoArgsFn(self)
    }
}

/// Adapter for `AsyncFn(Request, &S, Chain)` middlewares.
#[doc(hidden)]
pub struct StatefulMiddlewareFn<F>(F);

impl<S, F, Resp> Middleware<S> for StatefulMiddlewareFn<F>
where
    S: 'static,
    F: 'static + AsyncFn(Request, &S, Chain<'_>) -> Resp,
    Resp: IntoResponse,
{
    fn transform<'a>(&'a self, state: &'a S, req: Request, chain: Chain<'a>) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)(req, state, chain).await.into_response() })
    }

    fn name(&self) -> &str {
        std::any::type_name::<F>()
    }
}

impl<S, F, Resp> IntoMiddleware<S, WithState> for F
where
    S: 'static,
    F: 'static + AsyncFn(Request, &S, Chain<'_>) -> Resp,
    Resp: IntoResponse,
{
    type Middleware = StatefulMiddlewareFn<F>;

    fn into_middleware(self) -> StatefulMiddlewareFn<F> {
        StatefulMiddlewareFn(self)
    }
}

/// Adapter for `AsyncFn(Request, Chain)` middlewares.
#[doc(hidden)]
pub struct StatelessMiddlewareFn<F>(F);

impl<S, F, Resp> Middleware<S> for StatelessMiddlewareFn<F>
where
    S: 'static,
    F: 'static + AsyncFn(Request, Chain<'_>) -> Resp,
    Resp: IntoResponse,
{
    fn transform<'a>(
        &'a self,
        _state: &'a S,
        req: Request,
        chain: Chain<'a>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)(req, chain).await.into_response() })
    }

    fn name(&self) -> &str {
        std::any::type_name::<F>()
    }
}

impl<S, F, Resp> IntoMiddleware<S, NoState> for F
where
    S: 'static,
    F: 'static + AsyncFn(Request, Chain<'_>) -> Resp,
    Resp: IntoResponse,
{
    type Middleware = StatelessMiddlewareFn<F>;

    fn into_middleware(self) -> StatelessMiddlewareFn<F> {
        StatelessMiddlewareFn(self)
    }
}
