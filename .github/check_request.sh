build parse-request
start
expect 'id: 42, name: alice' curl 127.0.0.1:9527/path/42/alice
expect 'page 2, 10 per page' curl '127.0.0.1:9527/query?page=2&per_page=10'
expect 'Some("demo")' curl -H 'user-agent: demo' 127.0.0.1:9527/headers
expect 'alice <a@b.c>' curl -d 'name=alice&email=a@b.c' 127.0.0.1:9527/form
expect 'photo: the file Cargo.toml, ' \
    curl -F title=holiday -F photo=@Cargo.toml 127.0.0.1:9527/upload
expect 'holiday: the cover Cargo.toml' \
    curl -F title=holiday -F cover=@Cargo.toml -F photos=@README.md 127.0.0.1:9527/album
expect '{"email":"a@b.c","password":"x"}' curl -H 'content-type: application/json' \
    -d '{"email":"a@b.c","password":"x"}' 127.0.0.1:9527/json
expect '9 byte(s)' curl -d 'raw bytes' 127.0.0.1:9527/bytes
expect 'you are alice' curl -H 'user: alice' 127.0.0.1:9527/me
expect 'HTTP/1.1 401' curl -i 127.0.0.1:9527/me
