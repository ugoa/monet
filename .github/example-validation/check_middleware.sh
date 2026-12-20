build define-middleware
printed() { grep -E '^(outer|inner|handler)' "$log"; }

start
expect 'handler' curl 127.0.0.1:9527/order/skipped
expect 'handler' printed
expect 'x-wrapped-by: outer' curl -i 127.0.0.1:9527/order
expect $'handler\nouter >\ninner >\nhandler\ninner <\nouter <' printed

expect 'HTTP/1.1 401' curl -i 127.0.0.1:9527/private
expect 'private' curl -H 'token: secret' 127.0.0.1:9527/private

for _ in 1 2 3; do
    expect 200 curl -s -o /dev/null -w '%{http_code}\n' 127.0.0.1:9527/limited
done
expect 429 curl -s -o /dev/null -w '%{http_code}\n' 127.0.0.1:9527/limited

expect 'HTTP/1.1 404' curl -i 127.0.0.1:9527/nowhere
