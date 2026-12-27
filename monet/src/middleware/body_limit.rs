use crate::{Middleware, Next, Request, Response};

pub const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;

#[doc = include_str!("../docs/middleware/body_limit.md")]
#[derive(Clone, Copy, Debug)]
pub struct BodyLimit(pub usize);

impl Middleware for BodyLimit {
    async fn transform(&self, mut req: Request, next: Next<'_>) -> Response {
        req.insert_ext(*self);
        next.run(req).await
    }
}
