//! Middlewares: steps that run around a route's handler.

pub mod catch_panic;
pub mod strip_prefix;

use std::{any::type_name, marker::PhantomData};

use crate::{
    request::Request,
    response::{IntoResponse, ResponseFuture},
    router::Chain,
    state::{StateMetadata, StateSet},
};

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

// ---------------------------------------------------------------------------------------
// Closure / `async fn` support.
//
// A middleware takes the request first, the chain second, and then any number of states (up to
// 16), each as `&T`, in whatever order you like:
//
//     async fn m(req: Request, chain: Chain<'_>) -> ..
//     async fn n(req: Request, chain: Chain<'_>, visits: &Visits) -> ..
//
// As for handlers, registration goes through `IntoMiddleware<M>`, where the inferred marker `M`
// tells the impls apart. See the `handler` module.
// ---------------------------------------------------------------------------------------

/// Marker: a type that implements [`Middleware`] itself.
#[doc(hidden)]
pub struct Custom;
/// Marker: `async fn(Request, Chain)`.
#[doc(hidden)]
pub struct Plain;
/// Marker: `async fn(Request, Chain, &A, ..)` with the states `T = (A, ..)`.
#[doc(hidden)]
pub struct WithStates<T>(PhantomData<fn() -> T>);

/// Anything that can be registered as a middleware.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a middleware",
    label = "not a middleware",
    note = "a middleware is an `async fn` whose parameters are the `Request`, the `Chain<'_>`, and \
            then up to 16 states, each as `&State`, in any order; or a type that implements \
            `Middleware`",
    note = "the request comes first and the chain second: \
            `async fn(req: Request, chain: Chain<'_>, auth: &Auth)`"
)]
pub trait IntoMiddleware<M>: 'static {
    type Middleware: Middleware;

    fn into_middleware(self) -> Self::Middleware;
}

impl<M: Middleware> IntoMiddleware<Custom> for M {
    type Middleware = M;

    fn into_middleware(self) -> M {
        self
    }
}

/// Adapter for `AsyncFn(Request, Chain)` middlewares.
#[doc(hidden)]
pub struct PlainFn<F>(F);

impl<F, Resp> Middleware for PlainFn<F>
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
    type Middleware = PlainFn<F>;

    fn into_middleware(self) -> PlainFn<F> {
        PlainFn(self)
    }
}

/// Adapter for `AsyncFn(Request, Chain, &A, ..)` middlewares, for any number of states.
#[doc(hidden)]
pub struct WithStatesFn<F, T>(F, PhantomData<fn() -> T>);

/// Writes the middleware form that takes the states `S1, ..`.
///
/// The adapter type is shared by all sizes: the tuple of states in the type tells the impls apart.
macro_rules! state_forms {
    ($($s:ident),+) => {
        impl<F, Resp, $($s),+> Middleware for WithStatesFn<F, ($($s,)+)>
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

        impl<F, Resp, $($s),+> IntoMiddleware<WithStates<($($s,)+)>> for F
        where
            F: 'static + AsyncFn(Request, Chain<'_>, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            type Middleware = WithStatesFn<F, ($($s,)+)>;

            fn into_middleware(self) -> Self::Middleware {
                WithStatesFn(self, PhantomData)
            }
        }
    };
}

state_forms!(S1);
state_forms!(S1, S2);
state_forms!(S1, S2, S3);
state_forms!(S1, S2, S3, S4);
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
