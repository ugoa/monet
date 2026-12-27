# OpenAPI

An OpenAPI document for a monet app, generated with [utoipa](https://docs.rs/utoipa).

## Usage

```sh
cargo run -p openapi
```

## Try it

```sh
J='content-type: application/json'
curl -H "$J" -d '{"name":"alice"}' 127.0.0.1:9527/users    # {"id":1,"name":"alice"}
curl 127.0.0.1:9527/users/1
curl -i 127.0.0.1:9527/users/2                             # 404
curl -i 127.0.0.1:9527/users/bob                           # 400: not a number
curl -i -H "$J" -d '{}' 127.0.0.1:9527/users               # 422: no name

curl 127.0.0.1:9527/openapi.json | jq
```

To browse the document, open it in an OpenAPI viewer, such as Swagger UI.
