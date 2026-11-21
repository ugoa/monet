pub mod catch_panic;
pub mod strip_prefix;

use std::{any::type_name, marker::PhantomData};

use crate::{
    request::Request,
    response::{IntoResponse, ResponseFuture},
    router::Next,
    state::{StateMetadata, States},
};

pub trait Middleware: 'static {
    #[must_use]
    fn transform<'a>(
        &'a self,
        states: &'a States,
        request: Request,
        next: Next<'a>,
    ) -> ResponseFuture<'a>;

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

#[doc(hidden)]
pub struct Custom;
#[doc(hidden)]
pub struct Plain;
#[doc(hidden)]
pub struct WithStates<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a middleware",
    label = "not a middleware",
    note = "a middleware is an `async fn` whose parameters are the `Request`, the `Next<'_>`, and \
            then up to 16 states, each as `&State`, in any order; or a type that implements \
            `Middleware`",
    note = "the request comes first and `next` second: \
            `async fn(req: Request, next: Next<'_>, auth: &Auth)`"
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

#[doc(hidden)]
pub struct PlainFn<F>(F);

impl<F, Resp> Middleware for PlainFn<F>
where
    F: 'static + AsyncFn(Request, Next<'_>) -> Resp,
    Resp: IntoResponse,
{
    fn transform<'a>(
        &'a self,
        _states: &'a States,
        req: Request,
        next: Next<'a>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move { (self.0)(req, next).await.into_response() })
    }

    fn name(&self) -> &str {
        type_name::<F>()
    }
}

impl<F, Resp> IntoMiddleware<Plain> for F
where
    F: 'static + AsyncFn(Request, Next<'_>) -> Resp,
    Resp: IntoResponse,
{
    type Middleware = PlainFn<F>;

    fn into_middleware(self) -> PlainFn<F> {
        PlainFn(self)
    }
}

#[doc(hidden)]
pub struct WithStatesFn<F, T>(F, PhantomData<fn() -> T>);

macro_rules! state_forms {
    ($($s:ident),+) => {
        impl<F, Resp, $($s),+> Middleware for WithStatesFn<F, ($($s,)+)>
        where
            F: 'static + AsyncFn(Request, Next<'_>, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            fn transform<'a>(
                &'a self,
                states: &'a States,
                req: Request,
                next: Next<'a>,
            ) -> ResponseFuture<'a> {
                Box::pin(async move {
                    (self.0)(req, next, $(states.expect::<$s>()),+).await.into_response()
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
            F: 'static + AsyncFn(Request, Next<'_>, $(&$s),+) -> Resp,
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
