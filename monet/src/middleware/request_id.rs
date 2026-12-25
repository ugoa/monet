use std::{
    cell::Cell,
    hash::{BuildHasher, RandomState},
};

use http::{HeaderName, HeaderValue};
use tracing::{Span, error, field};

use crate::{Middleware, NEVER_FAIL, Next, Request, Response};

const X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

type MakeId = Box<dyn Fn(&Request) -> String>;

/// Gives each request an id, which its log lines carry and its response sends back. See
/// [Request id](crate::middleware#request-id) for more details.
pub struct RequestId {
    make_id: MakeId,
}

impl RequestId {
    /// Creates a new `RequestId` middleware, which makes ids such as `3f9a0c1d2b4e5f67-42`.
    pub fn new() -> Self {
        // A new random prefix for each worker, so ids stay unique across restarts and servers.
        let prefix = RandomState::new().hash_one(());
        let count = Cell::new(0u64);
        Self {
            make_id: Box::new(move |_req| {
                count.set(count.get() + 1);
                format!("{prefix:016x}-{}", count.get())
            }),
        }
    }

    /// User defined method to makes ids, such as UUIDs. It's only called when a request doesn't
    /// bring its own `x-request-id`. If it returns something that isn't a valid id, the request
    /// goes without one and an error shows up in the logs.
    pub fn make_id(mut self, make_id: impl Fn(&Request) -> String + 'static) -> Self {
        self.make_id = Box::new(make_id);
        self
    }
}

impl Default for RequestId {
    fn default() -> Self {
        Self::new()
    }
}

impl Middleware for RequestId {
    async fn transform(&self, mut req: Request, next: Next<'_>) -> Response {
        let id = match req.headers().get(&X_REQUEST_ID) {
            Some(id) if is_valid(id.as_bytes()) => Some(id.clone()),
            _ => {
                let id = (self.make_id)(&req);
                if is_valid(id.as_bytes()) {
                    let id = HeaderValue::try_from(id).expect(NEVER_FAIL);
                    req.headers_mut().insert(X_REQUEST_ID, id.clone());
                    Some(id)
                } else {
                    error!(
                        "`make_id` returned {id:?}, which isn't a valid request id: it needs \
                         visible ASCII characters"
                    );
                    req.headers_mut().remove(X_REQUEST_ID);
                    None
                }
            }
        };
        if let Some(id) = &id {
            Span::current().record("request_id", field::display(id.to_str().expect(NEVER_FAIL)));
        }
        let mut response = next.run(req).await;
        if let Some(id) = id {
            response.headers_mut().entry(X_REQUEST_ID).or_insert(id);
        }
        response
    }
}

/// Only visible characters are allowed.
fn is_valid(id: &[u8]) -> bool {
    !id.is_empty() && id.iter().all(u8::is_ascii_graphic)
}
