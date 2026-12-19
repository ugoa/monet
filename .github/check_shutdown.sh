build graceful-shutdown
# The request in flight still gets its answer.
start
curl -s 127.0.0.1:9527/slow >"$tmp/slow" &
request=$!
sleep 1
stop
wait "$request" || fail "the request was cut off, curl exited with status $?"
expect 'done after 5s' cat "$tmp/slow"

# A second Ctrl-C stops at once.
start
curl -s 127.0.0.1:9527/slow >"$tmp/slow" &
sleep 1
kill -INT "$server"
logged 'signal again to stop now'
kill -INT "$server"
for _ in {1..20}; do
    kill -0 "$server" 2>/dev/null || break
    sleep 0.1
done
! kill -0 "$server" 2>/dev/null || fail "a second Ctrl-C didn't stop the server within 2s"
server=

start
expect 'stopping' curl 127.0.0.1:9527/quit
stopped
