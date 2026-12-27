# Manage State

Each worker builds its state in the app factory, which can be async. A state that all workers
share is a clone of one `Arc`, so it has to be `Send` and `Sync`. A state that each worker owns
needs no lock at all. A module can also bring its own router and state, which `merge` adds to the
app's.

## Usage

```sh
cargo run -p manage-state
```

## Try it

Each curl opens a new connection, and connections go to the two workers in turn:

```sh
curl 127.0.0.1:9527/
curl 127.0.0.1:9527/auth/login
curl 127.0.0.1:9527/stats     # visits of all workers, and the requests of this worker
curl 127.0.0.1:9527/stats     # the other worker: the same visits, its own count
```
