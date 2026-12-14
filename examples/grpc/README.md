# gRPC

A gRPC service with plain handlers: a unary call, a server stream and a bidirectional stream, from
`proto/greeter.proto`, and the standard health service that load balancers and Kubernetes probes
call.

## Usage

```sh
cargo run -p grpc
# or on compio
cargo run -p grpc --features compio-rt
```

The server listens on `127.0.0.1:9527`, with HTTP/2 without TLS (h2c).

## Try it

With [grpcurl](https://github.com/fullstorydev/grpcurl). The server has the reflection service, so
grpcurl learns the services and messages from it and needs no `.proto` files:

```sh
# the services, and the methods and messages of one
grpcurl -plaintext 127.0.0.1:9527 list
grpcurl -plaintext 127.0.0.1:9527 describe greeter.Greeter

# one reply
grpcurl -plaintext -d '{"name": "Ada"}' 127.0.0.1:9527 greeter.Greeter/SayHello

# an error status: INVALID_ARGUMENT
grpcurl -plaintext -d '{}' 127.0.0.1:9527 greeter.Greeter/SayHello

# three replies, one every half second
grpcurl -plaintext -d '{"name": "Ada"}' 127.0.0.1:9527 greeter.Greeter/Countdown

# a deadline: only the first reply arrives within 1 s, then DEADLINE_EXCEEDED
grpcurl -plaintext -max-time 1 -d '{"name": "Ada"}' 127.0.0.1:9527 greeter.Greeter/Countdown

# a reply to each message
grpcurl -plaintext -d '{"name": "Ada"} {"name": "Bob"}' 127.0.0.1:9527 greeter.Greeter/Chat
```

A method that the service doesn't have gets `UNIMPLEMENTED`.

`-max-time` sends the deadline in the `grpc-timeout` header. The server ends the call at that
deadline too, so `Countdown` stops its stream and doesn't keep working for a client that left. The
handler needs no code for it.

Each call also ends with trailers, which `grpcurl -v` shows under "Response trailers received":
`x-worker-greetings` on `SayHello`, `x-invalid-field` on its error, and `x-answered` on `Chat`,
which is counted while the stream runs.

### Health checks

The standard health service, which load balancers and Kubernetes probes call, is built into monet:

```sh
# the whole server: SERVING
grpcurl -plaintext 127.0.0.1:9527 grpc.health.v1.Health/Check

# one service; an unknown one gets NOT_FOUND
grpcurl -plaintext -d '{"service": "greeter.Greeter"}' 127.0.0.1:9527 grpc.health.v1.Health/Check

# the status now, then each change, until Ctrl-C
grpcurl -plaintext -d '{"service": "greeter.Greeter"}' 127.0.0.1:9527 grpc.health.v1.Health/Watch
```

## Re-generate the message

`src/greeter.rs` holds the messages of `proto/greeter.proto` as prost types. It was generated with
`protoc` and the [protoc-gen-prost](https://github.com/neoeinstein/protoc-gen-prost) plugin,
to re-generate it by yourself, install below tools and run them from current folder:

```sh
brew install protobuf            # protoc; or your system's package manager
cargo install protoc-gen-prost   # the plugin that writes prost code

cd examples/grpc
protoc --proto_path=proto --prost_out=src --prost_opt=flat_output_dir greeter.proto
```

* `flat_output_dir` writes `src/greeter.rs` directly, instead of into a `greeter/` folder.

The reflection service reads `src/descriptors.bin`, the descriptions of both `.proto` files.
`proto/health.proto` has the messages of the health service that monet has built in, so it is only
in the descriptions, not in the generated code. After a change to a `.proto` file, write the
descriptions again:

```sh
protoc --proto_path=proto --include_imports --descriptor_set_out=src/descriptors.bin \
  greeter.proto health.proto
```
