# ServeDir panics for missing files, 304, 412 and invalid names

- Labels: bug
- Found by: the comment audit of 2026-11-21, while checking a stale comment against the code

## Problem

`ServeDir::call` in `monet/src/handler/serve_dir.rs` handles only a served file:

```rust
match open_file(req, path, buf_size, append).await {
    Ok(OpenFileOutput::FileOpened(file_output)) => build_response(*file_output).await,
    Err(e) => panic!("normal error {e}"),
    _ => panic!("fetal error"),
}
```

Every other outcome panics and closes the connection: `FileNotFound`, a directory without an index,
`NotModified`, `PreconditionFailed`, `InvalidFilename` and any I/O error. A request for a missing
file therefore gets no response instead of a 404.

## Proposed fix

Map each outcome to its response: 404 for `FileNotFound` and `InvalidFilename`, 304 for
`NotModified`, 412 for `PreconditionFailed`, and 500 for an I/O error.
