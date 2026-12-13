# gRPC

A gRPC service with plain handlers: a unary call, a server stream and a bidirectional stream, from
`proto/greeter.proto`, and the standard health service that load balancers and Kubernetes probes
call.

## Usage

```sh
cargo run -p grpc
# or on compio
cargo run -p grpc --features compio
```

The server listens on `127.0.0.1:9527`, with HTTP/2 without TLS (h2c).

## Try it

With [grpcurl](https://github.com/fullstorydev/grpcurl), from this folder:

```sh
# one reply
grpcurl -plaintext -proto proto/greeter.proto -d '{"name": "Ada"}' \
  127.0.0.1:9527 greeter.Greeter/SayHello

# an error status: INVALID_ARGUMENT
grpcurl -plaintext -proto proto/greeter.proto -d '{}' 127.0.0.1:9527 greeter.Greeter/SayHello

# three replies, one every half second
grpcurl -plaintext -proto proto/greeter.proto -d '{"name": "Ada"}' \
  127.0.0.1:9527 greeter.Greeter/Countdown

# a deadline: only the first reply arrives within 1 s, then DEADLINE_EXCEEDED
grpcurl -plaintext -max-time 1 -proto proto/greeter.proto -d '{"name": "Ada"}' \
  127.0.0.1:9527 greeter.Greeter/Countdown

# a reply to each message
grpcurl -plaintext -proto proto/greeter.proto -d '{"name": "Ada"} {"name": "Bob"}' \
  127.0.0.1:9527 greeter.Greeter/Chat
```

A method that the service doesn't have gets `UNIMPLEMENTED`.

The health service is built into monet; `proto/health.proto` only tells grpcurl its messages:

```sh
# the whole server: SERVING
grpcurl -plaintext -proto proto/health.proto 127.0.0.1:9527 grpc.health.v1.Health/Check

# one service; an unknown one gets NOT_FOUND
grpcurl -plaintext -proto proto/health.proto -d '{"service": "greeter.Greeter"}' \
  127.0.0.1:9527 grpc.health.v1.Health/Check

# the status now, then each change, until Ctrl-C
grpcurl -plaintext -proto proto/health.proto -d '{"service": "greeter.Greeter"}' \
  127.0.0.1:9527 grpc.health.v1.Health/Watch
```

`-max-time` sends the deadline in the `grpc-timeout` header. The server ends the call at that
deadline too, so `Countdown` stops its stream and doesn't keep working for a client that left. The
handler needs no code for it.

Each call also ends with trailers, which `grpcurl -v` shows under "Response trailers received":
`x-worker-greetings` on `SayHello`, `x-invalid-field` on its error, and `x-answered` on `Chat`,
which is counted while the stream runs.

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
