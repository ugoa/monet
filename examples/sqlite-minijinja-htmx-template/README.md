# SQLite, minijinja and htmx Todo List

A todo list support both tokio & compio.

On tokio it reaches the database through SeaORM, and on compio through Diesel. Both use the same
database and table.

## Usage

```sh
cd examples/sqlite-minijinja-htmx-template
cargo run                                           # tokio and SeaORM
cargo run --no-default-features --features compio   # compio and Diesel
```

Then visit http://127.0.0.1:9527.
