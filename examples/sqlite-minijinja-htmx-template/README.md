# SQLite, minijinja and htmx Todo List

A todo list that runs on both tokio and compio.

On tokio it reaches the database through SeaORM, and on compio through Diesel. Both use the same
database and table.

## Usage

```sh
cd examples/sqlite-minijinja-htmx-template
cargo run                                           # tokio and SeaORM
cargo run --no-default-features --features compio-rt   # compio and Diesel
```

Then visit http://127.0.0.1:9527.

## Import a todo list

The Import form uploads a text file as `multipart/form-data`. Each line of the file becomes a
pending todo, and blank lines are skipped:

```text
Buy milk
Call mom
Water the plants
```

The handler reads the form with `into_multipart_form`, into a struct with an `UploadedFile` field.
The imported todos are ordinary todos, so they can be edited, checked and deleted like the others.
A file can hold up to 500 todos, within the 2 MiB body limit. A file with more adds nothing.

```sh
curl -F file=@todos.txt 127.0.0.1:9527/import
```
