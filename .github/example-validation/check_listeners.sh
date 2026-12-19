build multiple-listeners
start
expect 'hello from 127.0.0.1:' curl 127.0.0.1:9527
expect 'hello from [::1]:' curl '[::1]:9527'
expect 'hello from a Unix socket' curl --unix-socket /tmp/monet.sock http://localhost/
stop
[[ ! -e /tmp/monet.sock ]] || fail "the server left /tmp/monet.sock"
