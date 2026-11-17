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
        chain: Chain<'a, S>,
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

impl<S, F, Resp> Middleware<S> for F
where
    S: 'static,
    F: 'static + AsyncFn(&S, Request, Chain<'_, S>) -> Resp,
    Resp: IntoResponse,
{
    fn transform<'a>(
        &'a self,
        state: &'a S,
        req: Request,
        chain: Chain<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move { (self)(state, req, chain).await.into_response() })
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

impl<S, F, Resp> Endpoint<S> for F
where
    S: 'static,
    F: 'static + AsyncFn(&S, Request) -> Resp,
    Resp: IntoResponse,
{
    fn call<'a>(&'a self, state: &'a S, req: Request) -> ResponseFuture<'a> {
        Box::pin(async move { (self)(state, req).await.into_response() })
    }
}
