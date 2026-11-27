use std::{
    any::{Any, type_name},
    marker::PhantomData,
};

use crate::{
    request::Request,
    response::{IntoResponse, ResponseFut},
    state::{StateMetadata, States},
};

/// `Any` to keep Handler's type information by downcast Any, useful to check
/// if a fallback handler is builtin or user customized
pub trait Handler: Any {
    fn call<'a>(&'a self, states: &'a States, req: Request) -> ResponseFut<'a>;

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

#[doc(hidden)]
pub struct Custom;
#[doc(hidden)]
pub struct RequestOnly;
#[doc(hidden)]
pub struct WithStates<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a handler",
    label = "not a handler",
    note = "a handler is an `async fn` whose first parameter is the `Request`, followed by up to \
            23 states, each as `&State`, in any order; or a type that implements `Handler`",
    note = "for example `(Request)`, `(Request, &Auth)`, `(Request, &Config, &Auth)`"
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

#[doc(hidden)]
pub struct RequestOnlyFn<F>(F);

impl<F, Resp> Handler for RequestOnlyFn<F>
where
    F: 'static + AsyncFn(Request) -> Resp,
    Resp: IntoResponse,
{
    fn call<'a>(&'a self, _states: &'a States, req: Request) -> ResponseFut<'a> {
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

#[doc(hidden)]
pub struct WithStatesFn<F, T>(F, PhantomData<fn() -> T>);

macro_rules! impl_handler {
    ($($s:ident),+) => {
        impl<F, Resp, $($s),+> Handler for WithStatesFn<F, ($($s,)+)>
        where
            F: 'static + AsyncFn(Request, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            fn call<'a>(&'a self, states: &'a States, req: Request) -> ResponseFut<'a> {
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

all_states!(impl_handler);
