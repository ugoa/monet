use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use futures::{StreamExt, channel::mpsc, future, stream};

use super::{Code, Reply, ReplyStream, Status};
use crate::{Control, Request, Router, router::post};

/// `SERVICE_UNKNOWN`, which `Watch` sends for a service that has no status yet.
const SERVICE_UNKNOWN: i32 = 3;

/// The status of a service in health checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServingStatus {
    Serving,
    NotServing,
}

impl ServingStatus {
    fn code(self) -> i32 {
        match self {
            Self::Serving => 1,
            Self::NotServing => 2,
        }
    }
}

/// gRPC's standard health service, `grpc.health.v1.Health`, which load balancers and Kubernetes
/// probes call. All clones share the same statuses, so a status set on any thread reaches every
/// worker.
#[derive(Clone)]
pub struct Health(Arc<Mutex<Statuses>>);

#[derive(Default)]
struct Statuses {
    services: HashMap<String, ServingStatus>,
    /// Each `Watch` call, told when a status changes.
    watchers: Vec<mpsc::UnboundedSender<()>>,
}

impl Health {
    /// Creates a health service that reports the whole server, the service `""`, as serving.
    pub fn new() -> Self {
        let health = Self(Arc::default());
        health.set("", ServingStatus::Serving);
        health
    }

    /// Sets the status of a service, such as `greeter.Greeter`, or of the whole server for `""`.
    pub fn set(&self, service: impl Into<String>, status: ServingStatus) {
        let mut statuses = self.lock();
        statuses.services.insert(service.into(), status);
        statuses
            .watchers
            .retain(|watcher| watcher.unbounded_send(()).is_ok());
    }

    /// Returns the `Check` and `Watch` routes, to merge into the app's router.
    pub fn router(&self) -> Router {
        let (check, watch) = (self.clone(), self.clone());
        Router::new()
            .at(
                "/grpc.health.v1.Health/Check",
                post(async move |req: Request| check.check(req).await),
            )
            .at(
                "/grpc.health.v1.Health/Watch",
                post(async move |req: Request, control: &Control| {
                    watch.clone().watch(req, control).await
                }),
            )
    }

    fn lock(&self) -> MutexGuard<'_, Statuses> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn status(&self, service: &str) -> Option<ServingStatus> {
        self.lock().services.get(service).copied()
    }

    async fn check(&self, req: Request) -> Result<Reply<HealthCheckResponse>, Status> {
        let service = read_service(req).await?;
        match self.status(&service) {
            Some(status) => Ok(Reply::new(HealthCheckResponse {
                status: status.code(),
            })),
            None => Err(Status::new(
                Code::NotFound,
                format!("unknown service: {service}"),
            )),
        }
    }

    /// Sends the status at once, then again each time it changes.
    async fn watch(self, req: Request, control: &Control) -> Result<ReplyStream, Status> {
        let service = read_service(req).await?;
        let (changed, changes) = mpsc::unbounded();
        {
            let mut statuses = self.lock();
            statuses.watchers.retain(|watcher| !watcher.is_closed());
            statuses.watchers.push(changed);
        }
        let mut last = None;
        let replies = stream::once(future::ready(()))
            .chain(changes)
            .filter_map(move |()| {
                let status = self
                    .status(&service)
                    .map_or(SERVICE_UNKNOWN, ServingStatus::code);
                let changed = last.replace(status) != Some(status);
                future::ready(changed.then_some(Ok(HealthCheckResponse { status })))
            });
        Ok(ReplyStream::new(replies, control.shutdown_triggered()))
    }
}

impl Default for Health {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads the service that a call asks about. A call without a message asks about the whole server.
async fn read_service(req: Request) -> Result<String, Status> {
    let mut messages = req.into_grpc_stream::<HealthCheckRequest>();
    let request = messages.next().await.transpose()?;
    Ok(request.unwrap_or_default().service)
}

#[derive(Clone, PartialEq, prost::Message)]
struct HealthCheckRequest {
    #[prost(string, tag = "1")]
    service: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct HealthCheckResponse {
    #[prost(int32, tag = "1")]
    status: i32,
}
