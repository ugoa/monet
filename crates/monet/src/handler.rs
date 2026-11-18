//! Handlers: what a route runs at the end of its middleware chain.

pub mod serve_dir;
pub mod serve_file;

use std::{any::type_name, marker::PhantomData};

use crate::{
    request::Request,
    response::{IntoResponse, ResponseFuture},
    state::{StateMetadata, StateSet},
};

/// The terminal handler of a route.
pub trait Handler: 'static {
    fn call<'a>(&'a self, states: &'a StateSet, req: Request) -> ResponseFuture<'a>;

    /// The states that this handler looks up with [`StateSet::expect`] or [`StateSet::get`].
    ///
    /// The server checks them before it starts, so that a missing state is reported at startup
    /// and not when a request arrives. Handlers that are `async fn`s report this automatically; a
    /// handler type that looks up states itself should list them here.
    fn need(&self, _out: &mut Vec<StateMetadata>) {}

    fn name(&self) -> &str {
        type_name::<Self>()
    }
}

impl std::fmt::Debug for dyn Handler {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Handler: {{{}}}", self.name())
    }
}

// ---------------------------------------------------------------------------------------
// Closure / `async fn` support.
//
// A handler takes the request first, and then any number of states (up to 16), each as `&T`, in
// whatever order you like:
//
//     async fn a(req: Request) -> ..                                   // the request only
//     async fn b(req: Request, auth: &Auth) -> ..                      // one state
//     async fn c(req: Request, cfg: &Config, visits: &Visits) -> ..    // several states
//
// A state is found by its type in the worker's `StateSet`, so the order of the states in a
// signature does not matter. The router knows which states each handler needs, so the server can
// check them all at startup.
//
// These forms can't all be blanket-implemented for `Handler` directly (the impls would overlap),
// so registration goes through `IntoHandler<M>`, where the marker `M` tells the impls apart. `M`
// is always inferred; users never name it, so all of this machinery is `#[doc(hidden)]` and not
// re-exported from the crate root.
// ---------------------------------------------------------------------------------------

/// Marker: a type that implements [`Handler`] itself.
#[doc(hidden)]
pub struct Custom;
/// Marker: `async fn(Request)`.
#[doc(hidden)]
pub struct RequestOnly;
/// Marker: `async fn(Request, &A, ..)` with the states `T = (A, ..)`.
#[doc(hidden)]
pub struct WithStates<T>(PhantomData<fn() -> T>);

/// Anything that can be registered as a route's handler.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a handler",
    label = "not a handler",
    note = "a handler is an `async fn` whose first parameter is the `Request`, followed by up to 16 states, each as `&State`, in any order; or a type that implements `Handler`",
    note = "for example `(Request)`, `(Request, &Auth)`, `(Request, &Config, &Auth)`",
    note = "a state is a plain `&T`: `&Request` is not a request, and `&mut T` is not allowed"
)]
pub trait IntoHandler<M>: 'static {
    type Handler: Handler;

    fn into_handler(self) -> Self::Handler;
}

impl<H: Handler> IntoHandler<Custom> for H {
    type Handler = H;

    fn into_handler(self) -> H {
        self
    }
}

/// Adapter for `AsyncFn(Request)` handlers.
#[doc(hidden)]
pub struct RequestOnlyFn<F>(F);

impl<F, Resp> Handler for RequestOnlyFn<F>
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

impl<F, Resp> IntoHandler<RequestOnly> for F
where
    F: 'static + AsyncFn(Request) -> Resp,
    Resp: IntoResponse,
{
    type Handler = RequestOnlyFn<F>;

    fn into_handler(self) -> RequestOnlyFn<F> {
        RequestOnlyFn(self)
    }
}

/// Adapter for `AsyncFn(Request, &A, ..)` handlers, for any number of states.
#[doc(hidden)]
pub struct WithStatesFn<F, T>(F, PhantomData<fn() -> T>);

/// Writes the handler form that takes the states `S1, ..`.
///
/// The adapter type is shared by all sizes: the tuple of states in the type tells the impls apart.
macro_rules! state_forms {
    ($($s:ident),+) => {
        impl<F, Resp, $($s),+> Handler for WithStatesFn<F, ($($s,)+)>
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

        impl<F, Resp, $($s),+> IntoHandler<WithStates<($($s,)+)>> for F
        where
            F: 'static + AsyncFn(Request, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            type Handler = WithStatesFn<F, ($($s,)+)>;

            fn into_handler(self) -> Self::Handler {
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
