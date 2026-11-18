pub mod endpoint;
pub mod middleware;

use std::{any::type_name, marker::PhantomData, pin::Pin};

use crate::{
    request::Request,
    response::{IntoResponse, Response},
    router::Chain,
    state::{Need, StateSet},
};

/// A boxed, non-`Send` response future borrowing from the handler and the worker's states.
pub type ResponseFuture<'a> = Pin<Box<dyn Future<Output = Response> + 'a>>;

/// A step in the request pipeline that may inspect/modify the request and the response.
///
/// `states` are the worker's states. They are borrowed (never cloned) for the duration of the
/// request, so interior mutability (`Cell`/`RefCell`) is all a middleware needs to mutate one.
pub trait Middleware: 'static {
    #[must_use]
    fn transform<'a>(
        &'a self,
        states: &'a StateSet,
        request: Request,
        chain: Chain<'a>,
    ) -> ResponseFuture<'a>;

    /// The states that this middleware looks up with [`StateSet::expect`] or [`StateSet::get`].
    ///
    /// The server checks them before it starts, so that a missing state is reported at startup
    /// and not when a request arrives. Middlewares that are `async fn`s report this
    /// automatically; a middleware type that looks up states itself should list them here.
    fn requires(&self, _out: &mut Vec<Need>) {}

    fn name(&self) -> &str {
        type_name::<Self>()
    }
}

impl std::fmt::Debug for dyn Middleware {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Middleware: {{{}}}", self.name())
    }
}

/// The terminal handler of a route.
pub trait Endpoint: 'static {
    fn call<'a>(&'a self, states: &'a StateSet, req: Request) -> ResponseFuture<'a>;

    /// The states that this endpoint looks up. See [`Middleware::requires`].
    fn requires(&self, _out: &mut Vec<Need>) {}

    fn name(&self) -> &str {
        type_name::<Self>()
    }
}

impl std::fmt::Debug for dyn Endpoint {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Endpoint: {{{}}}", self.name())
    }
}

// ---------------------------------------------------------------------------------------
// Closure / `async fn` support.
//
// Endpoints may take the request, any number of states (up to four, each as `&T`), both, or
// neither. The request comes first, and then the states in the order that you like:
//
//     async fn a() -> ..                               // nothing
//     async fn b(req: Request) -> ..                   // the request
//     async fn c(auth: &Auth) -> ..                    // a state
//     async fn d(cfg: &Config, visits: &Visits) -> ..  // two states
//     async fn e(req: Request, auth: &Auth) -> ..      // the request and a state
//
// Middlewares always take the request (they need it for `chain.next(req)`) and the chain, with
// the states between them: `(Request, Chain)` or `(Request, &A, .., Chain)`.
//
// A state is found by its type in the worker's `StateSet`. The router knows which states each
// handler needs, so the server can check them all at startup.
//
// These forms can't all be blanket-implemented for `Endpoint` directly (the impls would
// overlap), so registration goes through `IntoEndpoint<M>` / `IntoMiddleware<M>`, where the
// marker `M` tells the impls apart. `M` is always inferred; users never name it, so all of this
// machinery is `#[doc(hidden)]` and not re-exported from the crate root.
// ---------------------------------------------------------------------------------------

/// Marker: a type that implements [`Endpoint`] / [`Middleware`] itself.
#[doc(hidden)]
pub struct Custom;
/// Marker: `async fn()`.
#[doc(hidden)]
pub struct NoArgs;
/// Marker: `async fn(Request)`.
#[doc(hidden)]
pub struct RequestOnly;
/// Marker: `async fn(&A, ..)` with the states `T = (A, ..)`.
#[doc(hidden)]
pub struct Parts<T>(PhantomData<fn() -> T>);
/// Marker: `async fn(Request, &A, ..)` with the states `T = (A, ..)`.
#[doc(hidden)]
pub struct RequestParts<T>(PhantomData<fn() -> T>);
/// Marker: middleware `async fn(Request, Chain)`.
#[doc(hidden)]
pub struct Plain;
/// Marker: middleware `async fn(Request, &A, .., Chain)` with the states `T = (A, ..)`.
#[doc(hidden)]
pub struct MiddlewareParts<T>(PhantomData<fn() -> T>);

/// Anything that can be registered as a route's endpoint.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as an endpoint",
    label = "not an endpoint",
    note = "an endpoint is an `async fn` that takes the request, up to four states (each as `&T`), both (the request first), or nothing",
    note = "for example `()`, `(Request)`, `(&Auth)`, `(&Config, &Visits)`, `(Request, &Auth)`",
    note = "a state is a plain `&T`: `&Request` is not a request, and `&mut T` is not allowed"
)]
pub trait IntoEndpoint<M>: 'static {
    type Endpoint: Endpoint;

    fn into_endpoint(self) -> Self::Endpoint;
}

/// Anything that can be registered as a middleware.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a middleware",
    label = "not a middleware",
    note = "a middleware is an `async fn(Request, Chain)` or `async fn(Request, &T, .., Chain)` with up to four states, or a type that implements `Middleware`",
    note = "the request comes first and the chain last; write the chain as `Chain<'_>`"
)]
pub trait IntoMiddleware<M>: 'static {
    type Middleware: Middleware;

    fn into_middleware(self) -> Self::Middleware;
}

impl<E: Endpoint> IntoEndpoint<Custom> for E {
    type Endpoint = E;

    fn into_endpoint(self) -> E {
        self
    }
}

impl<M: Middleware> IntoMiddleware<Custom> for M {
    type Middleware = M;

    fn into_middleware(self) -> M {
        self
    }
}

/// Adapter for `AsyncFn()` endpoints.
#[doc(hidden)]
pub struct NoArgsFn<F>(F);

impl<F, Resp> Endpoint for NoArgsFn<F>
where
    F: 'static + AsyncFn() -> Resp,
    Resp: IntoResponse,
{
    fn call<'a>(&'a self, _states: &'a StateSet, _req: Request) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)().await.into_response() })
    }

    fn name(&self) -> &str {
        type_name::<F>()
    }
}

impl<F, Resp> IntoEndpoint<NoArgs> for F
where
    F: 'static + AsyncFn() -> Resp,
    Resp: IntoResponse,
{
    type Endpoint = NoArgsFn<F>;

    fn into_endpoint(self) -> NoArgsFn<F> {
        NoArgsFn(self)
    }
}

/// Adapter for `AsyncFn(Request)` endpoints.
#[doc(hidden)]
pub struct RequestOnlyFn<F>(F);

impl<F, Resp> Endpoint for RequestOnlyFn<F>
where
    F: 'static + AsyncFn(Request) -> Resp,
    Resp: IntoResponse,
{
    fn call<'a>(&'a self, _states: &'a StateSet, req: Request) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)(req).await.into_response() })
    }

    fn name(&self) -> &str {
        type_name::<F>()
    }
}

impl<F, Resp> IntoEndpoint<RequestOnly> for F
where
    F: 'static + AsyncFn(Request) -> Resp,
    Resp: IntoResponse,
{
    type Endpoint = RequestOnlyFn<F>;

    fn into_endpoint(self) -> RequestOnlyFn<F> {
        RequestOnlyFn(self)
    }
}

/// Adapter for `AsyncFn(Request, Chain)` middlewares.
#[doc(hidden)]
pub struct PlainMiddlewareFn<F>(F);

impl<F, Resp> Middleware for PlainMiddlewareFn<F>
where
    F: 'static + AsyncFn(Request, Chain<'_>) -> Resp,
    Resp: IntoResponse,
{
    fn transform<'a>(
        &'a self,
        _states: &'a StateSet,
        req: Request,
        chain: Chain<'a>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)(req, chain).await.into_response() })
    }

    fn name(&self) -> &str {
        type_name::<F>()
    }
}

impl<F, Resp> IntoMiddleware<Plain> for F
where
    F: 'static + AsyncFn(Request, Chain<'_>) -> Resp,
    Resp: IntoResponse,
{
    type Middleware = PlainMiddlewareFn<F>;

    fn into_middleware(self) -> PlainMiddlewareFn<F> {
        PlainMiddlewareFn(self)
    }
}

/// Writes the adapters for handlers and middlewares that take the states `A, ..`.
///
/// `$ep`, `$ep_req` and `$mw` are the names of the three adapter types of this arity.
macro_rules! state_forms {
    ($ep:ident, $ep_req:ident, $mw:ident; $($a:ident),+) => {
        /// Adapter for `AsyncFn(&A, ..)` endpoints.
        #[doc(hidden)]
        pub struct $ep<F, T>(F, PhantomData<fn() -> T>);

        impl<F, Resp, $($a),+> Endpoint for $ep<F, ($($a,)+)>
        where
            F: 'static + AsyncFn($(&$a),+) -> Resp,
            Resp: IntoResponse,
            $($a: 'static,)+
        {
            fn call<'a>(&'a self, states: &'a StateSet, _req: Request) -> ResponseFuture<'a> {
                Box::pin(async move {
                    (self.0)($(states.expect::<$a>()),+).await.into_response()
                })
            }

            fn requires(&self, out: &mut Vec<Need>) {
                $(out.push(Need::of::<$a>());)+
            }

            fn name(&self) -> &str {
                type_name::<F>()
            }
        }

        impl<F, Resp, $($a),+> IntoEndpoint<Parts<($($a,)+)>> for F
        where
            F: 'static + AsyncFn($(&$a),+) -> Resp,
            Resp: IntoResponse,
            $($a: 'static,)+
        {
            type Endpoint = $ep<F, ($($a,)+)>;

            fn into_endpoint(self) -> Self::Endpoint {
                $ep(self, PhantomData)
            }
        }

        /// Adapter for `AsyncFn(Request, &A, ..)` endpoints.
        #[doc(hidden)]
        pub struct $ep_req<F, T>(F, PhantomData<fn() -> T>);

        impl<F, Resp, $($a),+> Endpoint for $ep_req<F, ($($a,)+)>
        where
            F: 'static + AsyncFn(Request, $(&$a),+) -> Resp,
            Resp: IntoResponse,
            $($a: 'static,)+
        {
            fn call<'a>(&'a self, states: &'a StateSet, req: Request) -> ResponseFuture<'a> {
                Box::pin(async move {
                    (self.0)(req, $(states.expect::<$a>()),+).await.into_response()
                })
            }

            fn requires(&self, out: &mut Vec<Need>) {
                $(out.push(Need::of::<$a>());)+
            }

            fn name(&self) -> &str {
                type_name::<F>()
            }
        }

        impl<F, Resp, $($a),+> IntoEndpoint<RequestParts<($($a,)+)>> for F
        where
            F: 'static + AsyncFn(Request, $(&$a),+) -> Resp,
            Resp: IntoResponse,
            $($a: 'static,)+
        {
            type Endpoint = $ep_req<F, ($($a,)+)>;

            fn into_endpoint(self) -> Self::Endpoint {
                $ep_req(self, PhantomData)
            }
        }

        /// Adapter for `AsyncFn(Request, &A, .., Chain)` middlewares.
        #[doc(hidden)]
        pub struct $mw<F, T>(F, PhantomData<fn() -> T>);

        impl<F, Resp, $($a),+> Middleware for $mw<F, ($($a,)+)>
        where
            F: 'static + AsyncFn(Request, $(&$a,)+ Chain<'_>) -> Resp,
            Resp: IntoResponse,
            $($a: 'static,)+
        {
            fn transform<'a>(
                &'a self,
                states: &'a StateSet,
                req: Request,
                chain: Chain<'a>,
            ) -> ResponseFuture<'a> {
                Box::pin(async move {
                    (self.0)(req, $(states.expect::<$a>(),)+ chain).await.into_response()
                })
            }

            fn requires(&self, out: &mut Vec<Need>) {
                $(out.push(Need::of::<$a>());)+
            }

            fn name(&self) -> &str {
                type_name::<F>()
            }
        }

        impl<F, Resp, $($a),+> IntoMiddleware<MiddlewareParts<($($a,)+)>> for F
        where
            F: 'static + AsyncFn(Request, $(&$a,)+ Chain<'_>) -> Resp,
            Resp: IntoResponse,
            $($a: 'static,)+
        {
            type Middleware = $mw<F, ($($a,)+)>;

            fn into_middleware(self) -> Self::Middleware {
                $mw(self, PhantomData)
            }
        }
    };
}

state_forms!(PartsFn1, RequestPartsFn1, MiddlewarePartsFn1; A);
state_forms!(PartsFn2, RequestPartsFn2, MiddlewarePartsFn2; A, B);
state_forms!(PartsFn3, RequestPartsFn3, MiddlewarePartsFn3; A, B, C);
state_forms!(PartsFn4, RequestPartsFn4, MiddlewarePartsFn4; A, B, C, D);
