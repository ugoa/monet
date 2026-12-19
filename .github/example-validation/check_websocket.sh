build websocket
echo_hello() { echo hello | websocat -n1 ws://localhost:9527/echo; }

start
expect 'hello' echo_hello
expect 'HTTP/1.1 400' curl -i 127.0.0.1:9527/echo

# Two guests chat, on two workers. The open pipes keep the guests connected.
sleep 5 | websocat ws://localhost:9527/chat >"$tmp/guest-1" &
sleep 1
{ echo hi; sleep 5; } | websocat ws://localhost:9527/chat >"$tmp/guest-2" &
sleep 1
expect 'guest-1 joined, served by worker' cat "$tmp/guest-1"
expect 'guest-2: hi' cat "$tmp/guest-1"
expect 'guest-2: hi' cat "$tmp/guest-2"
workers() { grep -o 'worker [01]$' "$tmp/guest-1" | sort -u | tr '\n' ' '; }
expect 'worker 0 worker 1' workers
stop
