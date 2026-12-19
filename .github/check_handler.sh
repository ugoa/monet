build define-handler
start
expect 'Hello, monet!' curl 127.0.0.1:9527/
expect 'you asked for /fn' curl 127.0.0.1:9527/fn
expect 'app: monet' curl 127.0.0.1:9527/fn-with-state
expect 'hello from monet' curl 127.0.0.1:9527/fn-with-states
expect 'from a closure' curl 127.0.0.1:9527/closure
expect 'hello' curl 127.0.0.1:9527/closure-with-state
expect 'version 1.0.0' curl 127.0.0.1:9527/custom
