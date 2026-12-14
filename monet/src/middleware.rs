#![doc = include_str!("docs/middleware.md")]

pub(crate) mod body_limit;
#[cfg(feature = "compression")]
pub(crate) mod compression;
pub(crate) mod cors;
pub(crate) mod timeout;

use std::{
    any::{Any, type_name},
    marker::PhantomData,
};

use crate::{
    request::Request,
    response::{IntoResponse, Response, ResponseFut},
    router::Chain,
    state::{State, StateType},
};

#[cfg(feature = "compression")]
pub use self::compression::Compression;
pub use self::{body_limit::BodyLimit, cors::Cors, timeout::Timeout};

/// Runs around requests. See [Writing middleware](crate::middleware#writing-middleware) for more
/// details.
#[allow(async_fn_in_trait)]
pub trait Middleware: Any {
    async fn transform(&self, request: Request, next: Next<'_>, state: &State) -> Response;

    /// Adds the states that this middleware takes, which a worker checks when it starts.
    fn required_state(&self) -> Vec<StateType> {
        Vec::new()
    }

    fn name(&self) -> &str {
        type_name::<Self>()
    }
}

/// A Erased [`Middleware`] that router actual uses to hide the lifetime in Middleware public API
pub(crate) trait ErasedMiddleware {
    fn transform_boxed<'a>(
        &'a self,
        request: Request,
        next: Next<'a>,
        state: &'a State,
    ) -> ResponseFut<'a>;

    fn required_state(&self) -> Vec<StateType>;

    fn name(&self) -> &str;
}

impl<M: Middleware> ErasedMiddleware for M {
    fn transform_boxed<'a>(
        &'a self,
        request: Request,
        next: Next<'a>,
        state: &'a State,
    ) -> ResponseFut<'a> {
        Box::pin(self.transform(request, next, state))
    }

    fn required_state(&self) -> Vec<StateType> {
        Middleware::required_state(self)
    }

    fn name(&self) -> &str {
        Middleware::name(self)
    }
}

impl std::fmt::Debug for dyn ErasedMiddleware {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Middleware: {{{}}}", self.name())
    }
}

/// The rest of the chain to run after a middleware. See
/// [Writing middleware](crate::middleware#writing-middleware) for more details.
pub struct Next<'a> {
    chain: &'a Chain,
    cursor: usize,
    state: &'a State,
}

impl std::fmt::Debug for Next<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Next")
            .field("cursor", &self.cursor)
            .finish()
    }
}

impl<'a> Next<'a> {
    pub(crate) fn new(chain: &'a Chain, state: &'a State) -> Self {
        Self {
            chain,
            state,
            cursor: chain.middlewares.len(),
        }
    }

    pub async fn run(mut self, req: Request) -> Response {
        if self.cursor > 0 {
            self.cursor -= 1;
            let mw = &self.chain.middlewares[self.cursor];
            let state = self.state;
            mw.transform_boxed(req, self, state).await
        } else {
            self.chain.handler.call_boxed(req, self.state).await
        }
    }
}

#[doc(hidden)]
pub struct Custom;
#[doc(hidden)]
pub struct Plain;
#[doc(hidden)]
pub struct WithState<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as a middleware",
    label = "not a middleware",
    note = "a middleware is an `async fn` whose parameters are the `Request`, the `Next<'_>`, and \
            then up to 12 states, each as `&T` in any order; or a type that implements \
            `Middleware`"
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
    async fn transform(&self, req: Request, next: Next<'_>, _state: &State) -> Response {
        (self.0)(req, next).await.into_response()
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
pub struct WithStateFn<F, T>(F, PhantomData<fn() -> T>);

macro_rules! impl_middleware {
    ($($s:ident),+) => {
        impl<F, Resp, $($s),+> Middleware for WithStateFn<F, ($($s,)+)>
        where
            F: 'static + AsyncFn(Request, Next<'_>, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            async fn transform(&self, req: Request, next: Next<'_>, state: &State) -> Response {
                (self.0)(req, next, $(state.expect::<$s>()),+).await.into_response()
            }

            fn required_state(&self) -> Vec<StateType> {
                vec![$(StateType::of::<$s>()),+]
            }

            fn name(&self) -> &str {
                type_name::<F>()
            }
        }

        impl<F, Resp, $($s),+> IntoMiddleware<WithState<($($s,)+)>> for F
        where
            F: 'static + AsyncFn(Request, Next<'_>, $(&$s),+) -> Resp,
            Resp: IntoResponse,
            $($s: 'static,)+
        {
            type Middleware = WithStateFn<F, ($($s,)+)>;

            fn into_middleware(self) -> Self::Middleware {
                WithStateFn(self, PhantomData)
            }
        }
    };
}

all_states!(impl_middleware);
