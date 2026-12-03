# Spawn Jobs and Tasks

Work that runs outside a request:

- `monet::block_on` migrates the database before the server starts.
- Once every worker has started, four server jobs announce the version, warm up, send a heartbeat
  every 5 seconds until the server stops, and report how long startup took. Watch stdout.
- Handlers spawn background tasks with `worker.spawn`.

## Usage

```sh
cargo run -p spawn-job
```

The server listens on `127.0.0.1:9527`.

## Try it

Each curl opens a connection, and connections go to the workers in turn. A task spawned by a
handler runs on that worker, so check it over the same connection:

```sh
curl 127.0.0.1:9527/status
curl 127.0.0.1:9527/fire                                      # stdout after 1s: plain task done
curl 127.0.0.1:9527/refresh                                   # cache warmed: false, 1 queued, 0 done
curl 127.0.0.1:9527/status
curl --rate 1/s 127.0.0.1:9527/refresh                        # cache warmed: true, 1 queued, 1 done
curl 127.0.0.1:9527/status
```

## Server jobs

A server job takes one of three forms. Each one runs on the thread that calls `run`, once every
worker has started, so it needn't be `Send`:

- A plain future: pass what calling the function returns, as in `.job(announce(version))`.
- An async function without arguments: pass the function itself, as in `.job(warm_up)`.
- An async function that takes the server's handle: pass the function itself, as in
  `.job(heartbeat)`. A graceful stop waits for it.

A closure may also borrow from `main`, as the one that reports how long startup took does. It
needn't be `'static`, because `run` returns only once every job is done.
