pub mod endpoint;
pub mod middleware;

use std::{any::type_name, marker::PhantomData, pin::Pin};

use crate::{
    request::Request,
    response::{IntoResponse, Response},
    router::Chain,
    state::{StateMetadata, StateSet},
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
    fn need(&self, _out: &mut Vec<StateMetadata>) {}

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

    /// The states that this endpoint looks up. See [`Middleware::need`].
    fn need(&self, _out: &mut Vec<StateMetadata>) {}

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
// An endpoint takes the request first, and then any number of states (up to 16), each as
// `&T`, in whatever order you like:
//
//     async fn a(req: Request) -> ..                                   // the request only
//     async fn b(req: Request, auth: &Auth) -> ..                      // one state
//     async fn c(req: Request, cfg: &Config, visits: &Visits) -> ..    // several states
//
// A middleware takes the request first, the chain second, and then any number of states (up to
// 16), each as `&T`, in whatever order you like:
//
//     async fn m(req: Request, chain: Chain<'_>) -> ..
//     async fn n(req: Request, chain: Chain<'_>, visits: &Visits) -> ..
//
// A state is found by its type in the worker's `StateSet`, so the order of the states in a
// signature does not matter. The router knows which states each handler needs, so the server can
// check them all at startup.
//
// These forms can't all be blanket-implemented for `Endpoint` directly (the impls would
// overlap), so registration goes through `IntoEndpoint<M>` / `IntoMiddleware<M>`, where the
// marker `M` tells the impls apart. `M` is always inferred; users never name it, so all of this
// machinery is `#[doc(hidden)]` and not re-exported from the crate root.
// ---------------------------------------------------------------------------------------

/// Marker: a type that implements [`Endpoint`] / [`Middleware`] itself.
#[doc(hidden)]
pub struct Custom;
/// Marker: `async fn(Request)`.
#[doc(hidden)]
pub struct RequestOnly;
/// Marker: `async fn(Request, &A, ..)` with the states `T = (A, ..)`.
#[doc(hidden)]
pub struct RequestParts<T>(PhantomData<fn() -> T>);
/// Marker: middleware `async fn(Request, Chain)`.
#[doc(hidden)]
pub struct Plain;
/// Marker: middleware `async fn(Request, Chain, &A, ..)` with the states `T = (A, ..)`.
#[doc(hidden)]
pub struct MiddlewareParts<T>(PhantomData<fn() -> T>);

/// Anything that can be registered as a route's endpoint.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as an endpoint",
    label = "not an endpoint",
    note = "an endpoint is an `async fn` whose first parameter is the `Request`, followed by up to 16 states, each as `&State`, in any order",
    note = "for example `(Request)`, `(Request, &Auth)`, `(Request, &Config, &Auth)`",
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
    note = "a middleware is an `async fn` whose parameters are the `Request`, the `Chain<'_>`, and then up to 16 states, each as `&State`, in any order; or a type that implements `Middleware`",
    note = "the request comes first and the chain second: `async fn(req: Request, chain: Chain<'_>, auth: &Auth)`"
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

/// Adapter for `AsyncFn(Request, &A, ..)` endpoints, for any number of states.
#[doc(hidden)]
pub struct RequestPartsFn<F, T>(F, PhantomData<fn() -> T>);

/// Adapter for `AsyncFn(Request, Chain, &A, ..)` middlewares, for any number of states.
#[doc(hidden)]
pub struct MiddlewarePartsFn<F, T>(F, PhantomData<fn() -> T>);

/// Writes the endpoint and middleware forms that take the states `S1, ..`.
///
/// The adapter types are shared by all sizes: the tuple of states in the type tells the impls
/// apart.
macro_rules! state_forms {
    ($($s:ident),+) => {
        impl<F, Resp, $($s),+> Endpoint for RequestPartsFn<F, ($($s,)+)>
        where
            F: 'static + AsyncFn(Request, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            fn call<'a>(&'a self, states: &'a StateSet, req: Request) -> ResponseFuture<'a> {
                Box::pin(async move {
                    (self.0)(req, $(states.expect::<$s>()),+).await.into_response()
                })
            }

            fn need(&self, out: &mut Vec<StateMetadata>) {
                $(out.push(StateMetadata::of::<$s>());)+
            }

            fn name(&self) -> &str {
                type_name::<F>()
            }
        }

        impl<F, Resp, $($s),+> IntoEndpoint<RequestParts<($($s,)+)>> for F
        where
            F: 'static + AsyncFn(Request, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            type Endpoint = RequestPartsFn<F, ($($s,)+)>;

            fn into_endpoint(self) -> Self::Endpoint {
                RequestPartsFn(self, PhantomData)
            }
        }

        impl<F, Resp, $($s),+> Middleware for MiddlewarePartsFn<F, ($($s,)+)>
        where
            F: 'static + AsyncFn(Request, Chain<'_>, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            fn transform<'a>(
                &'a self,
                states: &'a StateSet,
                req: Request,
                chain: Chain<'a>,
            ) -> ResponseFuture<'a> {
                Box::pin(async move {
                    (self.0)(req, chain, $(states.expect::<$s>()),+).await.into_response()
                })
            }

            fn need(&self, out: &mut Vec<StateMetadata>) {
                $(out.push(StateMetadata::of::<$s>());)+
            }

            fn name(&self) -> &str {
                type_name::<F>()
            }
        }

        impl<F, Resp, $($s),+> IntoMiddleware<MiddlewareParts<($($s,)+)>> for F
        where
            F: 'static + AsyncFn(Request, Chain<'_>, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            type Middleware = MiddlewarePartsFn<F, ($($s,)+)>;

            fn into_middleware(self) -> Self::Middleware {
                MiddlewarePartsFn(self, PhantomData)
            }
        }
    };
}

state_forms!(S1);
state_forms!(S1, S2);
state_forms!(S1, S2, S3);
// state_forms!(S1, S2, S3, S4);
state_forms!(S1, S2, S3, S4, S5);
state_forms!(S1, S2, S3, S4, S5, S6);
state_forms!(S1, S2, S3, S4, S5, S6, S7);
state_forms!(S1, S2, S3, S4, S5, S6, S7, S8);
state_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9);
state_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10);
state_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11);
state_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12);
state_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13);
state_forms!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14);
state_forms!(
    S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15
);
state_forms!(
    S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16
);


// ==============================================
// Recursive expansion of the state_forms! macro:
// state_forms!(S1, S2, S3, S4);
// ==============================================
impl<F, Resp, S1, S2, S3, S4> Endpoint for RequestPartsFn<F, (S1, S2, S3, S4)>
where
    F: 'static + AsyncFn(Request, &S1, &S2, &S3, &S4) -> Resp,
    Resp: IntoResponse,
    S1: 'static,
    S2: 'static,
    S3: 'static,
    S4: 'static,
{
    fn call<'a>(&'a self, states: &'a StateSet, req: Request) -> ResponseFuture<'a> {
        Box::pin(async move {
            (self.0)(
                req,
                states.expect::<S1>(),
                states.expect::<S2>(),
                states.expect::<S3>(),
                states.expect::<S4>(),
            )
            .await
            .into_response()
        })
    }
    fn need(&self, out: &mut Vec<StateMetadata>) {
        out.push(StateMetadata::of::<S1>());
        out.push(StateMetadata::of::<S2>());
        out.push(StateMetadata::of::<S3>());
        out.push(StateMetadata::of::<S4>());
    }
    fn name(&self) -> &str {
        type_name::<F>()
    }
}
impl<F, Resp, S1, S2, S3, S4> IntoEndpoint<RequestParts<(S1, S2, S3, S4)>> for F
where
    F: 'static + AsyncFn(Request, &S1, &S2, &S3, &S4) -> Resp,
    Resp: IntoResponse,
    S1: 'static,
    S2: 'static,
    S3: 'static,
    S4: 'static,
{
    type Endpoint = RequestPartsFn<F, (S1, S2, S3, S4)>;
    fn into_endpoint(self) -> Self::Endpoint {
        RequestPartsFn(self, PhantomData)
    }
}
impl<F, Resp, S1, S2, S3, S4> Middleware for MiddlewarePartsFn<F, (S1, S2, S3, S4)>
where
    F: 'static + AsyncFn(Request, Chain<'_>, &S1, &S2, &S3, &S4) -> Resp,
    Resp: IntoResponse,
    S1: 'static,
    S2: 'static,
    S3: 'static,
    S4: 'static,
{
    fn transform<'a>(
        &'a self,
        states: &'a StateSet,
        req: Request,
        chain: Chain<'a>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            (self.0)(
                req,
                chain,
                states.expect::<S1>(),
                states.expect::<S2>(),
                states.expect::<S3>(),
                states.expect::<S4>(),
            )
            .await
            .into_response()
        })
    }
    fn need(&self, out: &mut Vec<StateMetadata>) {
        out.push(StateMetadata::of::<S1>());
        out.push(StateMetadata::of::<S2>());
        out.push(StateMetadata::of::<S3>());
        out.push(StateMetadata::of::<S4>());
    }
    fn name(&self) -> &str {
        type_name::<F>()
    }
}
impl<F, Resp, S1, S2, S3, S4> IntoMiddleware<MiddlewareParts<(S1, S2, S3, S4)>> for F
where
    F: 'static + AsyncFn(Request, Chain<'_>, &S1, &S2, &S3, &S4) -> Resp,
    Resp: IntoResponse,
    S1: 'static,
    S2: 'static,
    S3: 'static,
    S4: 'static,
{
    type Middleware = MiddlewarePartsFn<F, (S1, S2, S3, S4)>;
    fn into_middleware(self) -> Self::Middleware {
        MiddlewarePartsFn(self, PhantomData)
    }
}

