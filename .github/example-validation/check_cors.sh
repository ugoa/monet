build cors
preflight() {
    curl -i -X OPTIONS 127.0.0.1:9527/api/note -H "Origin: $1" \
        -H 'Access-Control-Request-Method: PUT' \
        -H 'Access-Control-Request-Headers: content-type, authorization'
}
cors_headers_without_origin() {
    curl -si 127.0.0.1:9527/api/note | grep -ci '^access-control-'
}

start
expect 'HTTP/1.1 204' preflight http://localhost:9527
expect 'access-control-allow-origin: http://localhost:9527' preflight http://localhost:9527
expect 'access-control-allow-methods: ' preflight http://localhost:9527
expect 'access-control-allow-headers: ' preflight http://localhost:9527
expect 'HTTP/1.1 403' preflight http://evil.example

expect '{"text":""}' curl -i 127.0.0.1:9527/api/note
expect 0 cors_headers_without_origin

# What the page's buttons send.
expect 'Send a header that' curl http://localhost:9527
expect 'access-control-expose-headers: etag' curl -i -H 'Origin: http://localhost:9527' \
    127.0.0.1:9527/api/note
expect '{"text":"hi"}' curl -i -X PUT 127.0.0.1:9527/api/note -H 'Origin: http://localhost:9527' \
    -H 'content-type: application/json' -H 'authorization: Bearer secret' -d '{"text":"hi"}'
expect 'HTTP/1.1 401' curl -i -X PUT 127.0.0.1:9527/api/note -d '{"text":"hi"}'
logged 'OPTIONS /api/note 204'
