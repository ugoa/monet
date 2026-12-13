use std::{cell::Cell, time::Duration};

use monet::{
    Request, Router, State,
    grpc::{Code, Health, Reflection, Reply, ReplyStream, ServingStatus, Status, Trailers},
    router::post,
    rt::time::sleep,
    stream::{self, Stream, StreamExt},
};

// The messages of `proto/greeter.proto`. After a change to it, generate them again from this
// folder with `protoc --proto_path=proto --prost_out=src --prost_opt=flat_output_dir greeter.proto`.
#[rustfmt::skip]
mod greeter;

use greeter::{HelloReply, HelloRequest};

/// How many greetings this worker sent. Each worker has its own, so it needs no lock.
struct Greeted(Cell<u32>);

/// `rpc SayHello (HelloRequest) returns (HelloReply)`. The count is known before the reply, so it
/// goes in the trailers as a plain pair.
async fn say_hello(req: Request, greeted: &Greeted) -> Result<Reply<HelloReply>, Status> {
    let hello: HelloRequest = req.into_grpc().await?;
    if hello.name.is_empty() {
        // An error carries trailers too, here the field that is wrong.
        let status = Status::new(Code::InvalidArgument, "the name is empty");
        return Err(status.trailers([("x-invalid-field", "name")]));
    }
    greeted.0.set(greeted.0.get() + 1);
    let message = format!("Hello {}", hello.name);
    Ok(Reply::new(HelloReply { message }).trailers([("x-worker-greetings", greeted.0.get())]))
}

/// `rpc Countdown (HelloRequest) returns (stream HelloReply)`: one reply every half second,
/// so a client deadline under 1.5 s ends the stream with `DEADLINE_EXCEEDED`.
async fn countdown(
    req: Request,
) -> Result<ReplyStream<impl Stream<Item = Result<HelloReply, Status>>>, Status> {
    let hello: HelloRequest = req.into_grpc().await?;
    let replies = stream::unfold(3, move |n| {
        let name = hello.name.clone();
        async move {
            if n == 0 {
                return None;
            }
            sleep(Duration::from_millis(500)).await;
            let reply = HelloReply {
                message: format!("{n}... {name}"),
            };
            Some((Ok(reply), n - 1))
        }
    });
    Ok(ReplyStream::new(replies))
}

/// `rpc Chat (stream HelloRequest) returns (stream HelloReply)`: answers each message as it
/// arrives. How many it answered is only known once the client ends the stream, so the stream
/// updates a `Trailers` handle, which the reply reads at the end.
async fn chat(req: Request) -> ReplyStream<impl Stream<Item = Result<HelloReply, Status>>> {
    let trailers = Trailers::new();
    let answered = trailers.clone();
    let replies = req
        .into_grpc_stream::<HelloRequest>()
        .enumerate()
        .map(move |(i, hello)| {
            answered.insert("x-answered", i + 1);
            hello.map(|hello| HelloReply {
                message: format!("Hi {}", hello.name),
            })
        });
    ReplyStream::new(replies).trailers(trailers)
}

fn main() {
    tracing_subscriber::fmt().init();

    // Shared by all workers: a status set here, or from any thread later, reaches every health
    // check.
    let health = Health::new();
    health.set("greeter.Greeter", ServingStatus::Serving);
    // The descriptions of `proto/*.proto`, for tools such as grpcurl. See the README to write
    // them again.
    let reflection = Reflection::new(include_bytes!("descriptors.bin")).expect("a descriptor set");

    monet::Server::new(move || {
        let greeter = Router::new()
            .at("/SayHello", post(say_hello))
            .at("/Countdown", post(countdown))
            .at("/Chat", post(chat));
        let router = Router::new()
            .nest("/greeter.Greeter", greeter)
            .merge(health.router())
            .merge(reflection.router());
        (router, State::new().add(Greeted(Cell::new(0))))
    })
    .bind(("127.0.0.1", 9527))
    .run();
}
