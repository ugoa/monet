build serve-static-dir
start
expect "$(cat public/site/about.html)" curl 127.0.0.1:9527/about
expect 'content-encoding: br' curl -I -H 'accept-encoding: br' 127.0.0.1:9527/style.css
expect 'content-length: 97' curl -I -H 'accept-encoding: br' 127.0.0.1:9527/style.css
expect 'content-encoding: zstd' \
    curl -s -o /dev/null -D - -H 'accept-encoding: zstd' 127.0.0.1:9527/
etag=$(curl -sI 127.0.0.1:9527/style.css | tr -d '\r' | sed -n 's/^etag: //p')
expect 'HTTP/1.1 304' curl -i -H "if-none-match: $etag" 127.0.0.1:9527/style.css

expect "$(cat public/docs/guide.html)" curl 127.0.0.1:9527/docs/v2/guide.html
expect 'HTTP/1.1 404' curl -i 127.0.0.1:9527/docs/v2/missing.html
expect 'is not part of the v2 docs' curl 127.0.0.1:9527/docs/v2/missing.html
expect "$(cat public/spa/index.html)" curl 127.0.0.1:9527/app/settings/profile
expect 'HTTP/1.1 206' curl -i -H 'range: bytes=0-15' 127.0.0.1:9527/downloads/notes.txt
expect '0123456789abcdef' curl -H 'range: bytes=0-15' 127.0.0.1:9527/downloads/notes.txt

expect 'ok' curl 127.0.0.1:9527/api/health
expect 'HTTP/1.1 404' curl -i 127.0.0.1:9527/%2e%2e/Cargo.toml
expect 'Disallow: /downloads/' curl 127.0.0.1:9527/robots.txt
