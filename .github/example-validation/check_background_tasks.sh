build spawn-background-tasks
start
logged 'serving v1.2.3'
logged 'ready after'
expect 'fired' curl 127.0.0.1:9527/fire
expect 'cache warmed: false' curl 127.0.0.1:9527/refresh 127.0.0.1:9527/status
expect 'cache warmed: true' curl --rate 1/s 127.0.0.1:9527/refresh 127.0.0.1:9527/status
logged 'INFO monet::worker::task: task 1 finished'
