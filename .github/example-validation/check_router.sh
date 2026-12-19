build define-router
start
expect 'GET /item' curl 127.0.0.1:9527/item
expect 'PATCH /item' curl -X PATCH 127.0.0.1:9527/item
expect 'HTTP/1.1 405' curl -i -X PUT 127.0.0.1:9527/item
expect 'PUT is not allowed here' curl -X PUT 127.0.0.1:9527/item
expect 'DELETE /anything' curl -X DELETE 127.0.0.1:9527/anything

expect 'search for "monet" in 2026' curl -X QUERY 127.0.0.1:9527/search \
    -H 'content-type: application/json' --data '{"title": "monet", "year": 2026}'
expect 'search for "monet" in any year' curl -X QUERY 127.0.0.1:9527/search --data 'title=monet'
expect 'HTTP/1.1 415' curl -i -X QUERY 127.0.0.1:9527/search -H 'content-type: text/plain' \
    --data 'monet'

expect 'file docs/2024/report.pdf' curl 127.0.0.1:9527/files/docs/2024/report.pdf
expect 'user 35, post 7' curl 127.0.0.1:9527/users/35/posts/7
expect 'POST /users' curl -X POST 127.0.0.1:9527/users

expect 'api v2, forward to /users/7' curl 127.0.0.1:9527/api/v2/proxy/users/7
expect 'HTTP/1.1 404' curl -i 127.0.0.1:9527/api/v2/nope
expect 'no API at ' curl 127.0.0.1:9527/api/v2/nope
expect 'HTTP/1.1 404' curl -i 127.0.0.1:9527/nowhere
expect 'no route for ' curl 127.0.0.1:9527/nowhere
