build handle-errors
J='content-type: application/json'
T=127.0.0.1:9527/transfer
head -c 3000000 /dev/zero >"$tmp/3mb"

start
expect 'bob is 30' curl -i -H "$J" -d '{"name":"bob","age":30}' 127.0.0.1:9527/signup
expect 'HTTP/1.1 415' curl -i -d '{"name":"bob","age":30}' 127.0.0.1:9527/signup
expect 'HTTP/1.1 400' curl -i -H "$J" -d '{"name":' 127.0.0.1:9527/signup
expect 'HTTP/1.1 422' curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/signup
expect 'HTTP/1.1 413' curl -i --data-binary "@$tmp/3mb" 127.0.0.1:9527/upload
expect 'stored 3000000 bytes' curl -i --data-binary "@$tmp/3mb" 127.0.0.1:9527/big/upload

expect 'HTTP/1.1 402' curl -i 127.0.0.1:9527/balance/bob
expect 'no account for carol' curl -i 127.0.0.1:9527/balance/carol
expect 'HTTP/1.1 422' curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/api/signup
expect '{"error":' curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/api/signup

expect 'HTTP/1.1 404' curl -i -H "$J" -d '{"from":"alice","to":"zed","amount":10}' $T
expect 'HTTP/1.1 409' curl -i -H "$J" -d '{"from":"bob","to":"alice","amount":10}' $T
expect 'HTTP/1.1 500' curl -i -H "$J" -d '{"from":"vault","to":"alice","amount":10}' $T
logged 'the ledger file is locked'

expect 'HTTP/1.1 500' curl -i 127.0.0.1:9527/reports/2025
logged 'the stored report for 2025 is corrupt'
expect 'HTTP/1.1 400' curl -i 127.0.0.1:9527/reports/last-year
expect 'HTTP/1.1 500' curl -i 127.0.0.1:9527/panic
logged 'a handler panicked'
logged 'method=GET path=/reports/last-year}: monet::rejection'
