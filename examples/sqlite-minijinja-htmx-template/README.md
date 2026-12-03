# SQLite, minijinja and htmx Todo List

A todo list built with SQLite, minijinja templates and htmx.

On tokio it reaches the database through SeaORM, and on compio through Diesel. Both use the same
table, so the same database file works with either runtime.

## Usage

```sh
cd examples/sqlite-minijinja-htmx-template
cargo run                                           # tokio and SeaORM
cargo run --no-default-features --features compio   # compio and Diesel
```

Then visit http://127.0.0.1:9527.

The database is `todos.db` in this folder. Set `TODO_DB` to use another file.

## How it's built

- **`src/main.rs`** holds the routes, the handlers and the server.
- **`src/error.rs`** holds the error of every handler. monet's errors keep their own responses, a
  bad title is shown next to its form, and an internal failure is logged with its causes while the
  client only learns that something went wrong.
- **`src/store_seaorm.rs`** is the store on tokio, through SeaORM. Each worker has its own small
  pool of connections, which runs on the worker's own runtime.
- **`src/store_diesel.rs`** is the store on compio, through Diesel. Diesel's calls block, so each
  one runs in compio's thread pool, and the worker thread keeps serving other requests in the
  meantime. Each worker has one connection, so its queries run one at a time; SQLite runs its
  writes one at a time anyway.
- **`templates/`** holds the pages and fragments that `render!` fills in, and **`static/`** holds
  the stylesheet.
