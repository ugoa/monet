use crate::{Middleware, Next, Request, ResponseFut};

pub const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;

/// Sets the largest request body in bytes, as
/// [Body size limit](crate::middleware#body-size-limit) explains.
#[derive(Clone, Copy, Debug)]
pub struct BodyLimit(pub usize);

impl Middleware for BodyLimit {
    fn transform<'a>(&'a self, mut req: Request, next: Next<'a>) -> ResponseFut<'a> {
        req.insert_ext(*self);
        Box::pin(next.run(req))
    }
}
