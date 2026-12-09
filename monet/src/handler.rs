use std::{
    any::{Any, type_name},
    marker::PhantomData,
};

use crate::{
    request::Request,
    response::{IntoResponse, ResponseFut},
    state::{State, StateType},
};

pub trait Handler: Any {
    fn call<'a>(&'a self, req: Request, state: &'a State) -> ResponseFut<'a>;

    /// Adds the states that this handler takes, which a worker checks when it starts.
    fn required_state(&self) -> Vec<StateType> {
        Vec::new()
    }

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
pub struct WithState<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a handler",
    label = "not a handler",
    note = "a handler is an `async fn` whose first parameter is the `Request`, followed by up to \
            12 states, each as `&T` in any order; or a type that implements `Handler`"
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
    fn call<'a>(&'a self, req: Request, _state: &'a State) -> ResponseFut<'a> {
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
pub struct WithStateFn<F, T>(F, PhantomData<fn() -> T>);

macro_rules! impl_handler {
    ($($s:ident),+) => {
        impl<F, Resp, $($s),+> Handler for WithStateFn<F, ($($s,)+)>
        where
            F: 'static + AsyncFn(Request, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            fn call<'a>(&'a self, req: Request, state: &'a State) -> ResponseFut<'a> {
                Box::pin(async move {
                    (self.0)(req, $(state.expect::<$s>()),+).await.into_response()
                })
            }

            fn required_state(&self) -> Vec<StateType> {
                vec![$(StateType::of::<$s>()),+]
            }

            fn name(&self) -> &str {
                type_name::<F>()
            }
        }

        impl<F, Resp, $($s),+> IntoHandler<WithState<($($s,)+)>> for F
        where
            F: 'static + AsyncFn(Request, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            type Handler = WithStateFn<F, ($($s,)+)>;

            fn into_handler(self) -> Self::Handler {
                WithStateFn(self, PhantomData)
            }
        }
    };
}

all_states!(impl_handler);
