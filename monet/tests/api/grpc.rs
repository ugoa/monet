use std::{future::pending, time::Duration};

use bytes::Bytes;
use http::{HeaderMap, StatusCode};
use http_body_util::BodyExt;
use monet::{
    Body, Control, IntoResponse, Request, Response, Router,
    grpc::{Code, Health, Reflection, Reply, ReplyStream, ServingStatus, Status, Trailers},
    middleware::BodyLimit,
    router::post,
    stream::{self, StreamExt},
    test_util::TestClient,
};
use prost::Message;

#[derive(Clone, PartialEq, prost::Message)]
struct Num {
    #[prost(int32, tag = "1")]
    n: i32,
}

fn frame(n: i32) -> Vec<u8> {
    frame_of(Num { n })
}

fn frame_of(message: impl Message) -> Vec<u8> {
    let message = message.encode_to_vec();
    let mut frame = vec![0];
    frame.extend_from_slice(&(message.len() as u32).to_be_bytes());
    frame.extend_from_slice(&message);
    frame
}

/// Splits a reply into its messages and its trailers.
async fn read(resp: Response) -> (Vec<i32>, HeaderMap) {
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "application/grpc");
    let body = resp.into_body().collect().await.unwrap();
    let trailers = body.trailers().cloned().unwrap_or_default();
    let mut data = body.to_bytes();
    let mut messages = Vec::new();
    while !data.is_empty() {
        assert_eq!(data[0], 0, "a reply message is never compressed");
        let len = u32::from_be_bytes(data[1..5].try_into().unwrap()) as usize;
        messages.push(Num::decode(&data[5..5 + len]).unwrap().n);
        data = data.slice(5 + len..);
    }
    (messages, trailers)
}

fn status_of(headers: &HeaderMap) -> (&str, Option<&str>) {
    let message = headers.get("grpc-message").map(|v| v.to_str().unwrap());
    (headers["grpc-status"].to_str().unwrap(), message)
}

async fn double(req: Request) -> Result<Reply<Num>, Status> {
    let num: Num = req.into_grpc().await?;
    if num.n < 0 {
        return Err(Status::new(Code::InvalidArgument, "n is negative"));
    }
    Ok(Reply::new(Num { n: num.n * 2 }))
}

async fn sum(req: Request) -> Result<Reply<Num>, Status> {
    let mut nums = req.into_grpc_stream::<Num>();
    let mut n = 0;
    while let Some(num) = nums.next().await {
        n += num?.n;
    }
    Ok(Reply::new(Num { n }))
}

async fn echo(req: Request, control: &Control) -> ReplyStream {
    ReplyStream::new(req.into_grpc_stream::<Num>(), control.shutdown_triggered())
}

async fn slow(_: Request) -> Reply<Num> {
    monet::rt::time::sleep(Duration::from_millis(200)).await;
    Reply::new(Num { n: 1 })
}

/// Sends one message, then never ends.
async fn stall(_: Request, control: &Control) -> ReplyStream {
    let messages = stream::iter([Ok(Num { n: 1 })]).chain(stream::pending());
    ReplyStream::new(messages, control.shutdown_triggered())
}

fn client() -> TestClient {
    let service = Router::new()
        .at("/Double", post(double))
        .at("/Sum", post(sum))
        .at("/Echo", post(echo))
        .at("/Text", post(async |_: Request| "not gRPC"))
        .at("/Locked", post(async |_: Request| StatusCode::UNAUTHORIZED))
        .at("/Slow", post(slow))
        .at("/Stall", post(stall));
    TestClient::new(
        Router::new()
            .nest("/test.Math", service)
            .wrap(BodyLimit(16)),
    )
}

/// Sends a gRPC call to a method of `test.Math`.
async fn call(client: &TestClient, method: &str, body: impl Into<Body>) -> Response {
    client
        .post(&format!("/test.Math/{method}"))
        .header("content-type", "application/grpc")
        .body(body)
        .await
}

#[test]
fn a_unary_call_replies_one_message_then_an_ok_status() {
    monet::block_on(async {
        let resp = call(&client(), "Double", frame(21)).await;
        let (messages, trailers) = read(resp).await;
        assert_eq!(messages, [42]);
        assert_eq!(status_of(&trailers), ("0", None));
    });
}

#[test]
fn an_error_status_ends_the_call_in_the_headers() {
    monet::block_on(async {
        let resp = call(&client(), "Double", frame(-1)).await;
        assert_eq!(resp.headers()["content-type"], "application/grpc");
        assert_eq!(status_of(resp.headers()), ("3", Some("n is negative")));
        assert!(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .is_empty()
        );
    });
}

#[test]
fn a_status_message_is_percent_encoded() {
    let resp = Status::new(Code::Internal, "naïve 100%").into_response();
    assert_eq!(status_of(resp.headers()), ("13", Some("na%C3%AFve 100%25")));
}

#[test]
fn messages_split_across_frames_are_read_whole() {
    monet::block_on(async {
        let bytes: Vec<u8> = [frame(1), frame(2), frame(300)].concat();
        // Chunks of 3 bytes cut every prefix and every message.
        let chunks: Vec<Result<Bytes, std::io::Error>> = bytes
            .chunks(3)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect();
        let body = Body::from_stream(stream::iter(chunks));
        let resp = call(&client(), "Sum", body).await;
        assert_eq!(read(resp).await.0, [303]);
    });
}

#[test]
fn a_reply_stream_sends_each_message_as_it_arrives() {
    monet::block_on(async {
        let body: Vec<u8> = [frame(1), frame(2), frame(3)].concat();
        let client = client();
        let resp = call(&client, "Echo", body).await;
        let (messages, trailers) = read(resp).await;
        assert_eq!(messages, [1, 2, 3]);
        assert_eq!(status_of(&trailers), ("0", None));
    });
}

#[test]
fn an_error_in_a_reply_stream_ends_it_with_that_status() {
    monet::block_on(async {
        let replies = stream::iter([
            Ok(Num { n: 1 }),
            Err(Status::new(Code::Aborted, "stop")),
            Ok(Num { n: 2 }),
        ]);
        let (messages, trailers) = read(ReplyStream::new(replies, pending()).into_response()).await;
        assert_eq!(messages, [1]);
        assert_eq!(status_of(&trailers), ("10", Some("stop")));
    });
}

#[test]
fn a_bad_request_ends_the_call_with_a_status() {
    monet::block_on(async {
        let client = client();
        let code = async |body: Vec<u8>| {
            let resp = call(&client, "Double", body).await;
            status_of(resp.headers()).0.to_owned()
        };
        let mut compressed = frame(1);
        compressed[0] = 1;
        assert_eq!(code(compressed).await, "12", "compressed");
        assert_eq!(code(frame(300)[..6].to_vec()).await, "13", "truncated");
        let too_large = [0, 0, 0, 0, 17].to_vec();
        assert_eq!(code(too_large).await, "8", "larger than the body limit");
        assert_eq!(code(Vec::new()).await, "13", "no message");
        let two = [frame(1), frame(2)].concat();
        assert_eq!(code(two).await, "13", "two messages");
    });
}

#[test]
fn a_response_that_isnt_grpc_becomes_a_status() {
    monet::block_on(async {
        let client = client();
        let status = async |method: &str| {
            let resp = call(&client, method, frame(1)).await;
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(resp.headers()["content-type"], "application/grpc");
            let (code, message) = status_of(resp.headers());
            (code.to_owned(), message.unwrap().to_owned())
        };
        let (code, message) = status("Divide").await;
        assert_eq!(code, "12", "an unknown method");
        assert!(message.starts_with("HTTP 404 Not Found"), "{message}");
        assert_eq!(status("Locked").await.0, "16", "a 401");
        assert_eq!(
            status("Text").await,
            ("2".to_owned(), "HTTP 200 OK: not gRPC".to_owned()),
            "a handler that replies with text"
        );
        let get = client
            .get("/test.Math/Double")
            .header("content-type", "application/grpc")
            .await;
        assert_eq!(status_of(get.headers()).0, "2", "a 405");
    });
}

#[test]
fn a_request_that_isnt_grpc_keeps_its_response() {
    monet::block_on(async {
        let resp = client().post("/test.Math/Divide").body(frame(1)).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    });
}

#[test]
fn a_reply_sends_its_trailers_after_the_message() {
    monet::block_on(async {
        let reply = Reply::new(Num { n: 1 }).trailers([("x-cost-ms", "17"), ("grpc-status", "5")]);
        let (messages, trailers) = read(reply.into_response()).await;
        assert_eq!(messages, [1]);
        assert_eq!(trailers["x-cost-ms"], "17");
        assert_eq!(
            status_of(&trailers),
            ("0", None),
            "the status wins over a trailer"
        );
    });
}

#[test]
fn a_reply_stream_sends_the_trailers_as_they_are_at_its_end() {
    monet::block_on(async {
        let trailers = Trailers::new();
        let counted = trailers.clone();
        let replies = stream::iter(1..=3).map(move |n| {
            counted.insert("x-items", n);
            Ok(Num { n })
        });
        let reply = ReplyStream::new(replies, pending()).trailers(trailers);
        let (messages, trailers) = read(reply.into_response()).await;
        assert_eq!(messages, [1, 2, 3]);
        assert_eq!(trailers["x-items"], "3");
        assert_eq!(status_of(&trailers), ("0", None));
    });
}

#[test]
fn an_error_status_carries_its_trailers() {
    monet::block_on(async {
        let status = Status::new(Code::NotFound, "gone").trailers([("x-retry-after", 5)]);
        let resp = status.clone().into_response();
        assert_eq!(resp.headers()["x-retry-after"], "5");
        assert_eq!(status_of(resp.headers()), ("5", Some("gone")));

        let trailers = Trailers::new();
        trailers.insert("x-items", 1);
        let replies = stream::iter([Ok(Num { n: 1 }), Err(status)]);
        let reply = ReplyStream::new(replies, pending()).trailers(trailers);
        let (messages, trailers) = read(reply.into_response()).await;
        assert_eq!(messages, [1]);
        assert_eq!(trailers["x-items"], "1");
        assert_eq!(trailers["x-retry-after"], "5");
        assert_eq!(status_of(&trailers), ("5", Some("gone")));
    });
}

#[test]
fn an_invalid_trailer_ends_the_call_with_internal() {
    monet::block_on(async {
        let reply = Reply::new(Num { n: 1 }).trailers([("x-bad", "a\nb")]);
        let (_, trailers) = read(reply.into_response()).await;
        let (code, message) = status_of(&trailers);
        assert_eq!(code, "13");
        assert!(
            message.unwrap().starts_with("invalid trailers: "),
            "{message:?}"
        );
    });
}

async fn call_with_timeout(client: &TestClient, method: &str, timeout: &str) -> Response {
    client
        .post(&format!("/test.Math/{method}"))
        .header("content-type", "application/grpc")
        .header("grpc-timeout", timeout)
        .body(frame(1))
        .await
}

#[test]
fn a_handler_that_passes_the_deadline_ends_with_deadline_exceeded() {
    monet::block_on(async {
        let resp = call_with_timeout(&client(), "Slow", "20m").await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(status_of(resp.headers()).0, "4");

        for timeout in ["5S", "1s", "123456789m"] {
            let (messages, trailers) =
                read(call_with_timeout(&client(), "Slow", timeout).await).await;
            assert_eq!(messages, [1], "{timeout}");
            assert_eq!(status_of(&trailers), ("0", None), "{timeout}");
        }
    });
}

#[test]
fn a_reply_stream_that_passes_the_deadline_ends_with_deadline_exceeded() {
    monet::block_on(async {
        let (messages, trailers) = read(call_with_timeout(&client(), "Stall", "50m").await).await;
        assert_eq!(messages, [1]);
        assert_eq!(status_of(&trailers).0, "4");
    });
}

#[test]
fn a_message_can_be_4_mib_without_a_body_limit() {
    monet::block_on(async {
        let len = post(async |req: Request, control: &Control| {
            let len = req
                .into_grpc_stream::<Vec<u8>>()
                .map(|m| m.map(|m| Num { n: m.len() as i32 }));
            ReplyStream::new(len, control.shutdown_triggered())
        });
        let client = TestClient::new(Router::new().at("/test.Bytes/Len", len));
        let send = async |message: Vec<u8>| {
            let message = message.encode_to_vec();
            let mut body = vec![0];
            body.extend_from_slice(&(message.len() as u32).to_be_bytes());
            body.extend_from_slice(&message);
            let req = client
                .post("/test.Bytes/Len")
                .header("content-type", "application/grpc");
            req.body(body).await
        };

        let (messages, trailers) = read(send(vec![7; 4 * 1024 * 1024 - 8]).await).await;
        assert_eq!(messages, [4 * 1024 * 1024 - 8]);
        assert_eq!(status_of(&trailers), ("0", None));

        let resp = send(vec![7; 4 * 1024 * 1024]).await;
        let code = match resp.headers().get("grpc-status") {
            Some(code) => code.clone(),
            None => read(resp).await.1["grpc-status"].clone(),
        };
        assert_eq!(code, "8");
    });
}

#[derive(Clone, PartialEq, prost::Message)]
struct HealthCheckRequest {
    #[prost(string, tag = "1")]
    service: String,
}

async fn health_call(client: &TestClient, method: &str, service: Option<&str>) -> Response {
    let req = client
        .post(&format!("/grpc.health.v1.Health/{method}"))
        .header("content-type", "application/grpc");
    match service {
        Some(service) => {
            let service = service.to_owned();
            req.body(frame_of(HealthCheckRequest { service })).await
        }
        None => req.await,
    }
}

/// The status in the next message of a `Watch` reply.
async fn next_status(body: &mut Body) -> i32 {
    let data = body.frame().await.unwrap().unwrap().into_data().unwrap();
    Num::decode(&data[5..]).unwrap().n
}

#[test]
fn a_health_check_reports_the_status_of_a_service() {
    monet::block_on(async {
        let health = Health::new();
        let client = TestClient::new(health.router());

        let (statuses, trailers) = read(health_call(&client, "Check", Some("")).await).await;
        assert_eq!(statuses, [1], "the whole server is serving");
        assert_eq!(status_of(&trailers), ("0", None));
        let (statuses, _) = read(health_call(&client, "Check", None).await).await;
        assert_eq!(
            statuses,
            [1],
            "a call without a message asks about the whole server"
        );

        let resp = health_call(&client, "Check", Some("greeter.Greeter")).await;
        assert_eq!(
            status_of(resp.headers()).0,
            "5",
            "an unknown service is NOT_FOUND"
        );

        health.set("greeter.Greeter", ServingStatus::NotServing);
        let (statuses, _) =
            read(health_call(&client, "Check", Some("greeter.Greeter")).await).await;
        assert_eq!(statuses, [2]);
    });
}

#[test]
fn a_health_watch_sends_the_status_then_each_change() {
    monet::block_on(async {
        let health = Health::new();
        let client = TestClient::new(health.router());
        let resp = health_call(&client, "Watch", Some("greeter.Greeter")).await;
        let mut body = resp.into_body();
        assert_eq!(next_status(&mut body).await, 3, "SERVICE_UNKNOWN");

        health.set("greeter.Greeter", ServingStatus::Serving);
        assert_eq!(next_status(&mut body).await, 1);

        // The same status again sends nothing, so the next message is the change after it.
        health.set("greeter.Greeter", ServingStatus::Serving);
        let other = health.clone();
        std::thread::spawn(move || other.set("greeter.Greeter", ServingStatus::NotServing))
            .join()
            .unwrap();
        assert_eq!(next_status(&mut body).await, 2);
    });
}

/// The parts of `descriptor.proto` and `reflection.proto` that the reflection test uses.
mod reflect {
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct FileSet {
        #[prost(message, repeated, tag = "1")]
        pub file: Vec<File>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct File {
        #[prost(string, tag = "1")]
        pub name: String,
        #[prost(string, tag = "2")]
        pub package: String,
        #[prost(string, repeated, tag = "3")]
        pub dependency: Vec<String>,
        #[prost(message, repeated, tag = "4")]
        pub message_type: Vec<Msg>,
        #[prost(message, repeated, tag = "6")]
        pub service: Vec<Service>,
        #[prost(message, repeated, tag = "7")]
        pub extension: Vec<Field>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Msg {
        #[prost(string, tag = "1")]
        pub name: String,
        #[prost(message, repeated, tag = "3")]
        pub nested_type: Vec<Msg>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Service {
        #[prost(string, tag = "1")]
        pub name: String,
        #[prost(message, repeated, tag = "2")]
        pub method: Vec<Named>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Named {
        #[prost(string, tag = "1")]
        pub name: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Field {
        #[prost(string, tag = "2")]
        pub extendee: String,
        #[prost(int32, tag = "3")]
        pub number: i32,
    }

    /// A question; each one sets one of the fields from 3 on.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Question {
        #[prost(string, optional, tag = "3")]
        pub file_by_filename: Option<String>,
        #[prost(string, optional, tag = "4")]
        pub file_containing_symbol: Option<String>,
        #[prost(message, optional, tag = "5")]
        pub file_containing_extension: Option<Extension>,
        #[prost(string, optional, tag = "6")]
        pub all_extension_numbers_of_type: Option<String>,
        #[prost(string, optional, tag = "7")]
        pub list_services: Option<String>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Extension {
        #[prost(string, tag = "1")]
        pub containing_type: String,
        #[prost(int32, tag = "2")]
        pub extension_number: i32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Answer {
        #[prost(message, optional, tag = "4")]
        pub files: Option<Files>,
        #[prost(message, optional, tag = "5")]
        pub numbers: Option<Numbers>,
        #[prost(message, optional, tag = "6")]
        pub services: Option<Services>,
        #[prost(message, optional, tag = "7")]
        pub error: Option<Error>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Files {
        #[prost(bytes = "vec", repeated, tag = "1")]
        pub file: Vec<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Numbers {
        #[prost(int32, repeated, tag = "2")]
        pub number: Vec<i32>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Services {
        #[prost(message, repeated, tag = "1")]
        pub service: Vec<Named>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Error {
        #[prost(int32, tag = "1")]
        pub code: i32,
    }
}

#[test]
fn reflection_describes_the_services_and_their_files() {
    use reflect::*;
    let named = |name: &str| Named { name: name.into() };
    let base = File {
        name: "base.proto".into(),
        package: "test.base".into(),
        message_type: vec![Msg {
            name: "Ping".into(),
            nested_type: vec![Msg {
                name: "Inner".into(),
                nested_type: vec![],
            }],
        }],
        ..File::default()
    };
    let svc = File {
        name: "svc.proto".into(),
        package: "test.svc".into(),
        dependency: vec!["base.proto".into()],
        service: vec![Service {
            name: "Pinger".into(),
            method: vec![named("Ping")],
        }],
        extension: vec![Field {
            extendee: ".test.base.Ping".into(),
            number: 100,
        }],
        ..File::default()
    };
    let set = FileSet {
        file: vec![base.clone(), svc.clone()],
    }
    .encode_to_vec();
    let client = TestClient::new(Reflection::new(&set).unwrap().router());
    let names = |answer: &Answer| -> Vec<String> {
        let files = &answer.files.as_ref().expect("files").file;
        files
            .iter()
            .map(|file| File::decode(&file[..]).unwrap().name)
            .collect()
    };

    monet::block_on(async {
        let questions = [
            Question {
                list_services: Some(String::new()),
                ..Question::default()
            },
            Question {
                file_containing_symbol: Some("test.svc.Pinger.Ping".into()),
                ..Question::default()
            },
            Question {
                file_containing_symbol: Some("test.base.Ping.Inner".into()),
                ..Question::default()
            },
            Question {
                file_by_filename: Some("nope.proto".into()),
                ..Question::default()
            },
            Question {
                all_extension_numbers_of_type: Some("test.base.Ping".into()),
                ..Question::default()
            },
            Question {
                file_containing_extension: Some(Extension {
                    containing_type: "test.base.Ping".into(),
                    extension_number: 100,
                }),
                ..Question::default()
            },
        ];
        let body: Vec<u8> = questions.into_iter().flat_map(frame_of).collect();
        let path = "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo";
        let resp = client
            .post(path)
            .header("content-type", "application/grpc")
            .body(body)
            .await;
        let body = resp.into_body().collect().await.unwrap();
        assert_eq!(body.trailers().unwrap()["grpc-status"], "0");
        let mut data = body.to_bytes();
        let mut answers = Vec::new();
        while !data.is_empty() {
            let len = u32::from_be_bytes(data[1..5].try_into().unwrap()) as usize;
            answers.push(Answer::decode(&data[5..5 + len]).unwrap());
            data = data.slice(5 + len..);
        }

        assert_eq!(answers.len(), 6);
        assert_eq!(
            answers[0].services.as_ref().unwrap().service,
            [named("test.svc.Pinger")]
        );
        assert_eq!(
            names(&answers[1]),
            ["svc.proto", "base.proto"],
            "a file, then its imports"
        );
        let sent = &answers[1].files.as_ref().unwrap().file[0];
        assert_eq!(
            *sent,
            svc.encode_to_vec(),
            "a file is sent as it is in the set"
        );
        assert_eq!(names(&answers[2]), ["base.proto"]);
        assert_eq!(answers[3].error.as_ref().unwrap().code, 5, "NOT_FOUND");
        assert_eq!(answers[4].numbers.as_ref().unwrap().number, [100]);
        assert_eq!(names(&answers[5]), ["svc.proto", "base.proto"]);

        let path = "/grpc.reflection.v1alpha.ServerReflection/ServerReflectionInfo";
        let question = Question {
            list_services: Some(String::new()),
            ..Question::default()
        };
        let resp = client
            .post(path)
            .header("content-type", "application/grpc")
            .body(frame_of(question))
            .await;
        let data = resp.into_body().collect().await.unwrap().to_bytes();
        let answer = Answer::decode(&data[5..]).unwrap();
        assert_eq!(answer.services.unwrap().service, [named("test.svc.Pinger")]);
    });
}

#[test]
fn reflection_refuses_bytes_that_arent_a_descriptor_set() {
    assert!(Reflection::new(b"not a descriptor set").is_err());
}
