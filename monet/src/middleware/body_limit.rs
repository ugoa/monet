use crate::{Middleware, Next, Request, Response, State};

pub const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;

/// Sets the largest request body in bytes. See [Body size limit](crate::middleware#body-size-limit)
/// for more details.
#[derive(Clone, Copy, Debug)]
pub struct BodyLimit(pub usize);

impl Middleware for BodyLimit {
    async fn transform(&self, mut req: Request, next: Next<'_>, _state: &State) -> Response {
        req.insert_ext(*self);
        next.run(req).await
    }
}
