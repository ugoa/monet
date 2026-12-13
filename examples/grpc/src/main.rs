use std::{cell::Cell, time::Duration};

use monet::{
    Request, Router, State,
    grpc::{self, Code, Reply, ReplyStream, Status},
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

/// `rpc SayHello (HelloRequest) returns (HelloReply)`
async fn say_hello(req: Request, greeted: &Greeted) -> Result<Reply<HelloReply>, Status> {
    let hello: HelloRequest = req.into_grpc().await?;
    if hello.name.is_empty() {
        return Err(Status::new(Code::InvalidArgument, "the name is empty"));
    }
    greeted.0.set(greeted.0.get() + 1);
    let message = format!(
        "Hello {}, greeting {} of this worker",
        hello.name,
        greeted.0.get()
    );
    Ok(Reply(HelloReply { message }))
}

/// `rpc Countdown (HelloRequest) returns (stream HelloReply)`: one reply every half second.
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
    Ok(ReplyStream(replies))
}

/// `rpc Chat (stream HelloRequest) returns (stream HelloReply)`: answers each message as it
/// arrives.
async fn chat(req: Request) -> ReplyStream<impl Stream<Item = Result<HelloReply, Status>>> {
    let replies = req.into_grpc_stream::<HelloRequest>().map(|hello| {
        hello.map(|hello| HelloReply {
            message: format!("Hi {}", hello.name),
        })
    });
    ReplyStream(replies)
}

fn main() {
    tracing_subscriber::fmt().init();

    monet::Server::new(|| {
        let greeter = Router::new()
            .at("/SayHello", post(say_hello))
            .at("/Countdown", post(countdown))
            .at("/Chat", post(chat))
            .fallback(grpc::unimplemented);
        let router = Router::new().nest("/greeter.Greeter", greeter);
        (router, State::new().add(Greeted(Cell::new(0))))
    })
    .bind("127.0.0.1:9527")
    .run();
}
