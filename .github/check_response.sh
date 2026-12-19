build build-response
start
expect 'a static str' curl -i 127.0.0.1:9527/str
expect 'HTTP/1.1 204' curl -i 127.0.0.1:9527/status
expect 'HTTP/1.1 418' curl -i 127.0.0.1:9527/status-and-body
expect 'content-type: text/html' curl -i 127.0.0.1:9527/html
expect '<h1>Hello from a template</h1>' curl -i 127.0.0.1:9527/page
expect 'content-type: text/html' curl -i 127.0.0.1:9527/page
expect 'Disallow: /admin' curl -i 127.0.0.1:9527/robots.txt
expect 'content-type: text/plain' curl -i 127.0.0.1:9527/robots.txt
expect '{"id":1,"name":"monet"}' curl -i 127.0.0.1:9527/json
expect 'x-powered-by: monet' curl -i 127.0.0.1:9527/headers
expect 'content-type: text/css' curl -i 127.0.0.1:9527/headers-and-body
expect 'HTTP/1.1 201' curl -i 127.0.0.1:9527/status-headers-and-body
expect 'location: /json' curl -i 127.0.0.1:9527/status-headers-and-body
expect 'location: /html' curl -i 127.0.0.1:9527/redirect
expect 'HTTP/1.1 200' curl -i 127.0.0.1:9527/empty
expect 'HTTP/1.1 202' curl -i 127.0.0.1:9527/builder
