gRPC calls, served by plain handlers.

A gRPC method is a `POST` route at `/<package>.<Service>/<Method>`. Its handler reads the message
with [`Request::into_grpc`](crate::Request::into_grpc), or the messages of a client stream with
[`Request::into_grpc_stream`](crate::Request::into_grpc_stream), and replies with a [`Reply`], a
[`ReplyStream`] or a [`Status`]. They take states like any other handler, so a service can keep
per-worker state such as an `Rc<RefCell<_>>`.

Messages are [prost](https://docs.rs/prost) types: generate them from `.proto` files with
`prost-build`, or derive them as below. gRPC runs over HTTP/2, which this feature turns on, and
clients connect with TLS through [`Server::bind_tls`](crate::Server::bind_tls), or without it
(h2c).

```rust
use std::{cell::Cell, rc::Rc};

use monet::{
    Control, Request, Router, State,
    grpc::{Code, Reply, ReplyStream, Status},
    router::post,
    stream::{self, StreamExt},
};

#[derive(Clone, PartialEq, prost::Message)]
struct HelloRequest {
    #[prost(string, tag = "1")]
    name: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct HelloReply {
    #[prost(string, tag = "1")]
    message: String,
}

struct Greeted(Rc<Cell<u32>>);

// rpc SayHello (HelloRequest) returns (HelloReply)
async fn say_hello(req: Request, greeted: &Greeted) -> Result<Reply<HelloReply>, Status> {
    let hello: HelloRequest = req.into_grpc().await?;
    if hello.name.is_empty() {
        return Err(Status::new(Code::InvalidArgument, "the name is empty"));
    }
    greeted.0.set(greeted.0.get() + 1);
    Ok(Reply::new(HelloReply { message: format!("Hello {}", hello.name) }))
}

// rpc Chat (stream HelloRequest) returns (stream HelloReply)
async fn chat(req: Request, control: &Control) -> ReplyStream {
    let replies = req.into_grpc_stream::<HelloRequest>().map(|hello| {
        hello.map(|hello| HelloReply { message: format!("Hi {}", hello.name) })
    });
    ReplyStream::new(replies, control.shutdown_triggered())
}

// rpc Countdown (HelloRequest) returns (stream HelloReply)
async fn countdown(req: Request, control: &Control) -> Result<ReplyStream, Status> {
    let hello: HelloRequest = req.into_grpc().await?;
    let replies = (1..=3).rev().map(move |n| Ok(HelloReply { message: format!("{n} {}", hello.name) }));
    Ok(ReplyStream::new(stream::iter(replies), control.shutdown_triggered()))
}

fn app() -> (Router, State) {
    let greeter = Router::new()
        .at("/SayHello", post(say_hello))
        .at("/Chat", post(chat))
        .at("/Countdown", post(countdown));
    let router = Router::new().nest("/hello.Greeter", greeter);
    (router, State::new().add(Greeted(Rc::default())))
}
```

When a gRPC call would get a response that isn't gRPC, such as a 404 for a method the service
doesn't have, a rejection, or a handler's panic, it gets a status instead, which gRPC clients can
read: `UNIMPLEMENTED` for the 404, and otherwise the HTTP status and text in its message.

# Trailers

A call ends with trailers: its status, plus any pairs a handler adds, such as totals that are only
known once a stream ends. [`Reply::trailers`] and [`Status::trailers`] take pairs known up front.
A [`ReplyStream`] takes a [`Trailers`] handle instead, which the stream fills in as it runs:

```rust
# use monet::{Control, Request, grpc::{ReplyStream, Trailers}, stream::{self, StreamExt}};
# #[derive(Clone, PartialEq, prost::Message)]
# struct Item { #[prost(uint32, tag = "1")] n: u32 }
async fn list(_req: Request, control: &Control) -> ReplyStream {
    let trailers = Trailers::new();
    let counted = trailers.clone();
    let items = stream::iter(1..=3).map(move |n| {
        counted.insert("x-items-sent", n);
        Ok(Item { n })
    });
    ReplyStream::new(items, control.shutdown_triggered()).trailers(trailers)
}
```

The status always wins over a pair of the same name, and an invalid pair ends the call with
`INTERNAL`.

# Health checks

[`Health`] is gRPC's standard health service, `grpc.health.v1.Health`, the one that Kubernetes
probes, Envoy and gRPC clients call. Merge its routes into the app and set each service's status.
The whole server, `""`, starts out as serving:

```rust
use monet::{Router, Server, grpc::{Health, ServingStatus}};

let health = Health::new();
health.set("greeter.Greeter", ServingStatus::Serving);
let status = health.clone();
let server = Server::new(move || Router::new().merge(health.router()));

// Later, from any thread: load balancers stop sending calls before the server stops.
status.set("", ServingStatus::NotServing);
```

`Check` answers with the status, or `NOT_FOUND` for a service without one. `Watch` sends the status
right away and then every change, with `SERVICE_UNKNOWN` until the service has a status.

# Reflection

[`Reflection`] is gRPC's standard reflection service. Tools such as grpcurl, grpcui and Postman
call it to learn a server's services and messages, so nobody needs the `.proto` files to try the
API. prost doesn't keep message descriptions in the code it generates, so they come from a
descriptor set that protoc writes next to the code:

```sh
protoc --proto_path=proto --include_imports --descriptor_set_out=src/descriptors.bin greeter.proto
```

```rust
use monet::{Router, Server, grpc::Reflection};
# macro_rules! include_bytes { ($path:literal) => { &[] as &[u8] } }

let reflection = Reflection::new(include_bytes!("descriptors.bin")).expect("a descriptor set");
let server = Server::new(move || Router::new().merge(reflection.router()));
```

It lists every service in the set. Since reflection shows the whole API, public servers often
leave it out.

# Limits

- The body limit applies to each message, and is 4 MiB without a
  [`BodyLimit`](crate::middleware::BodyLimit), like in other gRPC servers.
- Compressed messages are refused with `UNIMPLEMENTED`, and replies are never compressed.
- The client's deadline, from its `grpc-timeout` header, ends the call with `DEADLINE_EXCEEDED`:
  a handler that's still running is dropped, and a reply stream ends at once. Keep long streams
  out of the [`Timeout`](crate::middleware::Timeout) middleware.
- A [`ReplyStream`] given [`Control::shutdown_triggered`](crate::Control::shutdown_triggered) ends
  with `UNAVAILABLE` when the server starts a graceful stop, and clients retry that on another
  server. A [`Reply`] still sends its message.
