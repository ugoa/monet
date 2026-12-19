build server-sent-events
start
expect 'EventSource("/clock")' curl http://localhost:9527
expect 'event: tick' curl -N --max-time 3 127.0.0.1:9527/clock
expect 'line 5 of 5' curl -N 127.0.0.1:9527/lines

# A graceful stop ends an open clock, and a client can resume it.
curl -sN -H 'last-event-id: 42' 127.0.0.1:9527/clock >"$tmp/clock" &
client=$!
logged 'a client resumed the clock after second 42'
stop
wait "$client" || fail "the clock was cut off, curl exited with status $?"
