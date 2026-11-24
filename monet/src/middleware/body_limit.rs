use crate::{Middleware, Next, Request, ResponseFuture, state::States};

/// The largest body that `into_bytes`, `into_json` and `into_form` read, unless a [`BodyLimit`]
/// sets another limit.
pub const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;

/// Sets the largest body that the routes it wraps will read.
#[derive(Clone, Copy, Debug)]
pub struct BodyLimit(pub usize);

impl Middleware for BodyLimit {
    fn transform<'a>(
        &'a self,
        _states: &'a States,
        mut req: Request,
        next: Next<'a>,
    ) -> ResponseFuture<'a> {
        req.insert_ext(*self);
        Box::pin(next.run(req))
    }
}
