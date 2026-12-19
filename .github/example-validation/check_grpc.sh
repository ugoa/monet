build grpc
start
expect 'greeter.Greeter' grpcurl -plaintext 127.0.0.1:9527 list
expect 'rpc SayHello' grpcurl -plaintext 127.0.0.1:9527 describe greeter.Greeter

expect '"message": "Hello Ada"' \
    grpcurl -plaintext -d '{"name": "Ada"}' 127.0.0.1:9527 greeter.Greeter/SayHello
expect 'Code: InvalidArgument' grpcurl -plaintext -d '{}' 127.0.0.1:9527 greeter.Greeter/SayHello
expect '"message": "1... Ada"' \
    grpcurl -plaintext -d '{"name": "Ada"}' 127.0.0.1:9527 greeter.Greeter/Countdown
expect '"message": "3... Ada"' \
    grpcurl -plaintext -max-time 1 -d '{"name": "Ada"}' 127.0.0.1:9527 greeter.Greeter/Countdown
expect 'Code: DeadlineExceeded' \
    grpcurl -plaintext -max-time 1 -d '{"name": "Ada"}' 127.0.0.1:9527 greeter.Greeter/Countdown
expect '"message": "Hi Bob"' \
    grpcurl -plaintext -d '{"name": "Ada"} {"name": "Bob"}' 127.0.0.1:9527 greeter.Greeter/Chat

# The trailers.
expect 'x-worker-greetings: ' \
    grpcurl -v -plaintext -d '{"name": "Ada"}' 127.0.0.1:9527 greeter.Greeter/SayHello
expect 'x-invalid-field: name' \
    grpcurl -v -plaintext -d '{}' 127.0.0.1:9527 greeter.Greeter/SayHello
expect 'x-answered: 2' \
    grpcurl -v -plaintext -d '{"name": "Ada"} {"name": "Bob"}' 127.0.0.1:9527 greeter.Greeter/Chat

# Health checks.
expect '"status": "SERVING"' grpcurl -plaintext 127.0.0.1:9527 grpc.health.v1.Health/Check
expect '"status": "SERVING"' grpcurl -plaintext -d '{"service": "greeter.Greeter"}' \
    127.0.0.1:9527 grpc.health.v1.Health/Check
expect 'Code: NotFound' grpcurl -plaintext -d '{"service": "nope"}' \
    127.0.0.1:9527 grpc.health.v1.Health/Check
expect '"status": "SERVING"' grpcurl -plaintext -max-time 1 -d '{"service": "greeter.Greeter"}' \
    127.0.0.1:9527 grpc.health.v1.Health/Watch
