build logging
count() { grep -c -- "$1" "$log"; }

start
expect 'welcome' curl 127.0.0.1:9527/signup
expect 'user 7' curl -H 'x-request-id: abc-123' 127.0.0.1:9527/users/7
expect 'HTTP/1.1 400' curl -i 127.0.0.1:9527/users/abc
expect 'HTTP/1.1 500' curl -i 127.0.0.1:9527/crash
stop
logged 'DEBUG monet::worker: worker 1 is ready'
logged 'INFO monet::server: listening on http://127.0.0.1:9527'
logged 'INFO monet::server: started 2 worker(s) on'
logged 'INFO monet::server::task: server task started at=examples/logging/src/main.rs:'
logged 'method=GET path=/signup}: monet::request: GET /signup 200'
logged 'INFO monet::worker::task: task 1 started at=examples/logging/src/main.rs:'
logged 'method=GET path=/users/7}:proxy{request_id="abc-123"}: logging: loading user 7'
logged 'method=GET path=/users/7}: monet::request: GET /users/7 200'
logged 'method=GET path=/users/abc}: monet::rejection: Failed to deserialize the path parameters'
logged 'method=GET path=/users/abc}: monet::request: GET /users/abc 400'
logged 'method=GET path=/crash}: monet::worker: a handler panicked: the handler broke method=GET path=/crash'
logged 'method=GET path=/crash}: monet::request: GET /crash 500'
logged 'INFO monet::server: stopping gracefully; signal again to stop now'
logged 'INFO monet::server::task: server task finished in'
logged 'INFO monet::worker::task: task 1 finished in'
logged 'DEBUG monet::worker: worker 1 stopped'
logged 'INFO monet::server: stopped'

# The filters.
export RUST_LOG=info
start
expect 'welcome' curl 127.0.0.1:9527/signup
logged 'INFO monet::worker::task: task 1 started'
stop
expect 0 count DEBUG

RUST_LOG=info,monet::worker::task=off
start
expect 'welcome' curl 127.0.0.1:9527/signup
logged 'GET /signup 200'
stop
expect 0 count monet::worker::task

RUST_LOG=info,monet::span=off
start
expect 'welcome' curl 127.0.0.1:9527/signup
logged 'INFO monet::request: GET /signup 200'
stop
expect 0 count 'request{'

RUST_LOG=warn,monet::request=info
start
expect 'welcome' curl 127.0.0.1:9527/signup
logged 'GET /signup 200'
stop
expect 0 count monet::server

RUST_LOG=logging=info,monet::span=info
start
expect 'user 7' curl 127.0.0.1:9527/users/7
logged 'method=GET path=/users/7}: logging: loading user 7'
stop
expect 0 count 'GET /users/7 200'
