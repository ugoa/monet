use crate::{Middleware, Next, Request, ResponseFut, state::States};

pub const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct BodyLimit(pub usize);

impl Middleware for BodyLimit {
    fn transform<'a>(
        &'a self,
        _states: &'a States,
        mut req: Request,
        next: Next<'a>,
    ) -> ResponseFut<'a> {
        req.insert_ext(*self);
        Box::pin(next.run(req))
    }
}
