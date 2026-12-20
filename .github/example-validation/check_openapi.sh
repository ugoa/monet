build openapi
J='content-type: application/json'
start
expect '{"id":1,"name":"alice"}' curl -H "$J" -d '{"name":"alice"}' 127.0.0.1:9527/users
expect '{"id":1,"name":"alice"}' curl 127.0.0.1:9527/users/1
expect 'HTTP/1.1 404' curl -i 127.0.0.1:9527/users/2
expect 'HTTP/1.1 400' curl -i 127.0.0.1:9527/users/bob
expect 'HTTP/1.1 422' curl -i -H "$J" -d '{}' 127.0.0.1:9527/users

curl -s 127.0.0.1:9527/openapi.json >"$tmp/openapi.json"
expect '3.1.0' jq -r .openapi "$tmp/openapi.json"
expect '["/users","/users/{id}"]' jq -c '.paths | keys' "$tmp/openapi.json"
expect '["id","path",true]' \
    jq -c '.paths["/users/{id}"].get.parameters[0] | [.name, .in, .required]' "$tmp/openapi.json"
expect '["NewUser","User"]' jq -c '.components.schemas | keys' "$tmp/openapi.json"
expect '["Users","MIT"]' jq -c '.info | [.title, .license.name]' "$tmp/openapi.json"
