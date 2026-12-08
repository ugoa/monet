# Manage State

How to manage states that all workers share, states that each worker owns, and states that a module
brings along with its router.

## Usage

```sh
cargo run -p manage-state
```

The server listens on `127.0.0.1:9527`.

## Try it

```sh
curl 127.0.0.1:9527/
curl 127.0.0.1:9527/visits            # the visits of all workers

curl -X PUT -d 'blue' 127.0.0.1:9527/kv/color
curl 127.0.0.1:9527/kv/color
curl 127.0.0.1:9527/kv/size           # 404

curl 127.0.0.1:9527/metrics           # each worker counts its own reports
curl 127.0.0.1:9527/stats             # the keys of all workers, and the ones this worker wrote
```

Each curl opens a connection, and connections go to the workers in turn. The login counter belongs
to each worker, so check it over the same connection:

```sh
curl 127.0.0.1:9527/auth/login 127.0.0.1:9527/auth/stats    # login #1, then 1 login(s)
```
