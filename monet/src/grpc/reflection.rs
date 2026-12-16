use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use bytes::Bytes;
use futures::StreamExt;
use prost::Message;

use super::{Code, ReplyStream};
use crate::{Control, Request, Router, router::post};

/// The standard reflection service of gRPC, which tools such as grpcurl, grpcui and Postman call
/// to learn the services, methods and messages of a server, so that they need no `.proto` files.
/// It serves both `grpc.reflection.v1` and the older `grpc.reflection.v1alpha`.
#[derive(Clone)]
pub struct Reflection(Arc<Index>);

struct Index {
    /// Each file as it is in the descriptor set, with the names of the files it imports.
    files: Vec<(Bytes, Vec<String>)>,
    file_names: HashMap<String, usize>,
    /// The file of each service, method, message and enum, by its full name.
    symbols: HashMap<String, usize>,
    services: Vec<String>,
    /// The type each extension extends, its number, and its file.
    extensions: Vec<(String, i32, usize)>,
}

impl Reflection {
    /// Reads a descriptor set, the bytes of a `FileDescriptorSet`, such as the file that
    /// `protoc --include_imports --descriptor_set_out=FILE` writes. Without `--include_imports`,
    /// tools can't see the files that the `.proto` files import.
    pub fn new(descriptor_set: &[u8]) -> Result<Self, prost::DecodeError> {
        let set = FileSet::decode(descriptor_set)?;
        let mut index = Index {
            files: Vec::with_capacity(set.file.len()),
            file_names: HashMap::new(),
            symbols: HashMap::new(),
            services: Vec::new(),
            extensions: Vec::new(),
        };
        for (i, raw) in set.file.into_iter().enumerate() {
            let file = FileInfo::decode(raw.clone())?;
            let prefix = match file.package.as_str() {
                "" => String::new(),
                package => format!("{package}."),
            };
            for service in &file.service {
                let name = format!("{prefix}{}", service.name);
                for method in &service.method {
                    index.symbols.insert(format!("{name}.{}", method.name), i);
                }
                index.symbols.insert(name.clone(), i);
                index.services.push(name);
            }
            for message in &file.message_type {
                index.add_message(&prefix, message, i);
            }
            for named in &file.enum_type {
                index.symbols.insert(format!("{prefix}{}", named.name), i);
            }
            index.add_extensions(&file.extension, i);
            index.file_names.insert(file.name, i);
            index.files.push((raw, file.dependency));
        }
        Ok(Self(Arc::new(index)))
    }

    /// The `ServerReflectionInfo` routes of both versions, to merge into the app's router.
    pub fn router(&self) -> Router {
        let (v1, v1alpha) = (self.clone(), self.clone());
        Router::new()
            .at(
                "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo",
                post(async move |req: Request, control: &Control| v1.clone().info(req, control)),
            )
            .at(
                "/grpc.reflection.v1alpha.ServerReflection/ServerReflectionInfo",
                post(async move |req: Request, control: &Control| {
                    v1alpha.clone().info(req, control)
                }),
            )
    }

    /// Answers each question of the client as it arrives.
    fn info(self, req: Request, control: &Control) -> ReplyStream {
        let questions = req.into_grpc_stream::<ServerReflectionRequest>();
        let answers = questions.map(move |question| Ok(self.answer(question?)));
        ReplyStream::new(answers, control.shutdown_triggered())
    }

    fn answer(&self, question: ServerReflectionRequest) -> ServerReflectionResponse {
        let index = &self.0;
        let answer = match &question.message_request {
            Some(MessageRequest::FileByFilename(name)) => {
                index.files_from(index.file_names.get(name), || format!("no file {name}"))
            }
            Some(MessageRequest::FileContainingSymbol(symbol)) => {
                let file = index.symbols.get(symbol.trim_start_matches('.'));
                index.files_from(file, || format!("no symbol {symbol}"))
            }
            Some(MessageRequest::FileContainingExtension(extension)) => {
                let file = index
                    .extensions
                    .iter()
                    .find_map(|(extendee, number, file)| {
                        let found = *extendee == extension.containing_type
                            && *number == extension.extension_number;
                        found.then_some(file)
                    });
                index.files_from(file, || {
                    let ExtensionRequest {
                        containing_type,
                        extension_number,
                    } = extension;
                    format!("no extension {extension_number} of {containing_type}")
                })
            }
            Some(MessageRequest::AllExtensionNumbersOfType(name)) => {
                if index.symbols.contains_key(name) {
                    let numbers = index
                        .extensions
                        .iter()
                        .filter(|(extendee, ..)| extendee == name);
                    MessageResponse::ExtensionNumbers(ExtensionNumberResponse {
                        base_type_name: name.clone(),
                        extension_number: numbers.map(|(_, number, _)| *number).collect(),
                    })
                } else {
                    not_found(format!("no type {name}"))
                }
            }
            Some(MessageRequest::ListServices(_)) => {
                MessageResponse::Services(ListServiceResponse {
                    service: index
                        .services
                        .iter()
                        .map(|name| ServiceResponse { name: name.clone() })
                        .collect(),
                })
            }
            None => MessageResponse::Error(ErrorResponse {
                error_code: Code::InvalidArgument as i32,
                error_message: "the request asks nothing".into(),
            }),
        };
        ServerReflectionResponse {
            valid_host: question.host.clone(),
            original_request: Some(question),
            message_response: Some(answer),
        }
    }
}

impl Index {
    fn add_message(&mut self, prefix: &str, message: &MessageInfo, file: usize) {
        let name = format!("{prefix}{}", message.name);
        let nested = format!("{name}.");
        for inner in &message.nested_type {
            self.add_message(&nested, inner, file);
        }
        for named in &message.enum_type {
            self.symbols.insert(format!("{nested}{}", named.name), file);
        }
        self.add_extensions(&message.extension, file);
        self.symbols.insert(name, file);
    }

    fn add_extensions(&mut self, extensions: &[FieldInfo], file: usize) {
        for field in extensions {
            let extendee = field.extendee.trim_start_matches('.').to_owned();
            self.extensions.push((extendee, field.number, file));
        }
    }

    /// The file, then every file it imports, directly or not.
    fn files_from(
        &self,
        file: Option<&usize>,
        missing: impl FnOnce() -> String,
    ) -> MessageResponse {
        let Some(&file) = file else {
            return not_found(missing());
        };
        let (mut queue, mut seen, mut files) = (vec![file], HashSet::from([file]), Vec::new());
        while let Some(i) = queue.pop() {
            let (raw, dependencies) = &self.files[i];
            files.push(raw.clone());
            for dependency in dependencies {
                if let Some(&j) = self.file_names.get(dependency)
                    && seen.insert(j)
                {
                    queue.push(j);
                }
            }
        }
        MessageResponse::Files(FileDescriptorResponse {
            file_descriptor_proto: files,
        })
    }
}

fn not_found(message: String) -> MessageResponse {
    MessageResponse::Error(ErrorResponse {
        error_code: Code::NotFound as i32,
        error_message: message,
    })
}

// The fields of `descriptor.proto` that the index needs; decoding skips the others.

#[derive(Clone, PartialEq, Message)]
struct FileSet {
    /// Each `FileDescriptorProto`, kept as its bytes to send it unchanged.
    #[prost(bytes = "bytes", repeated, tag = "1")]
    file: Vec<Bytes>,
}

#[derive(Clone, PartialEq, Message)]
struct FileInfo {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(string, tag = "2")]
    package: String,
    #[prost(string, repeated, tag = "3")]
    dependency: Vec<String>,
    #[prost(message, repeated, tag = "4")]
    message_type: Vec<MessageInfo>,
    #[prost(message, repeated, tag = "5")]
    enum_type: Vec<NamedInfo>,
    #[prost(message, repeated, tag = "6")]
    service: Vec<ServiceInfo>,
    #[prost(message, repeated, tag = "7")]
    extension: Vec<FieldInfo>,
}

#[derive(Clone, PartialEq, Message)]
struct MessageInfo {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(message, repeated, tag = "3")]
    nested_type: Vec<MessageInfo>,
    #[prost(message, repeated, tag = "4")]
    enum_type: Vec<NamedInfo>,
    #[prost(message, repeated, tag = "6")]
    extension: Vec<FieldInfo>,
}

#[derive(Clone, PartialEq, Message)]
struct NamedInfo {
    #[prost(string, tag = "1")]
    name: String,
}

#[derive(Clone, PartialEq, Message)]
struct ServiceInfo {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(message, repeated, tag = "2")]
    method: Vec<NamedInfo>,
}

#[derive(Clone, PartialEq, Message)]
struct FieldInfo {
    #[prost(string, tag = "2")]
    extendee: String,
    #[prost(int32, tag = "3")]
    number: i32,
}

// The messages of `grpc/reflection/v1/reflection.proto`, which v1alpha shares.

#[derive(Clone, PartialEq, Message)]
struct ServerReflectionRequest {
    #[prost(string, tag = "1")]
    host: String,
    #[prost(oneof = "MessageRequest", tags = "3, 4, 5, 6, 7")]
    message_request: Option<MessageRequest>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
enum MessageRequest {
    #[prost(string, tag = "3")]
    FileByFilename(String),
    #[prost(string, tag = "4")]
    FileContainingSymbol(String),
    #[prost(message, tag = "5")]
    FileContainingExtension(ExtensionRequest),
    #[prost(string, tag = "6")]
    AllExtensionNumbersOfType(String),
    #[prost(string, tag = "7")]
    ListServices(String),
}

#[derive(Clone, PartialEq, Message)]
struct ExtensionRequest {
    #[prost(string, tag = "1")]
    containing_type: String,
    #[prost(int32, tag = "2")]
    extension_number: i32,
}

#[derive(Clone, PartialEq, Message)]
struct ServerReflectionResponse {
    #[prost(string, tag = "1")]
    valid_host: String,
    #[prost(message, optional, tag = "2")]
    original_request: Option<ServerReflectionRequest>,
    #[prost(oneof = "MessageResponse", tags = "4, 5, 6, 7")]
    message_response: Option<MessageResponse>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
enum MessageResponse {
    #[prost(message, tag = "4")]
    Files(FileDescriptorResponse),
    #[prost(message, tag = "5")]
    ExtensionNumbers(ExtensionNumberResponse),
    #[prost(message, tag = "6")]
    Services(ListServiceResponse),
    #[prost(message, tag = "7")]
    Error(ErrorResponse),
}

#[derive(Clone, PartialEq, Message)]
struct FileDescriptorResponse {
    #[prost(bytes = "bytes", repeated, tag = "1")]
    file_descriptor_proto: Vec<Bytes>,
}

#[derive(Clone, PartialEq, Message)]
struct ExtensionNumberResponse {
    #[prost(string, tag = "1")]
    base_type_name: String,
    #[prost(int32, repeated, tag = "2")]
    extension_number: Vec<i32>,
}

#[derive(Clone, PartialEq, Message)]
struct ListServiceResponse {
    #[prost(message, repeated, tag = "1")]
    service: Vec<ServiceResponse>,
}

#[derive(Clone, PartialEq, Message)]
struct ServiceResponse {
    #[prost(string, tag = "1")]
    name: String,
}

#[derive(Clone, PartialEq, Message)]
struct ErrorResponse {
    #[prost(int32, tag = "1")]
    error_code: i32,
    #[prost(string, tag = "2")]
    error_message: String,
}
