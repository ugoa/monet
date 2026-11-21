# ServeDir reads each file into memory whole

- Labels: enhancement, performance
- Found by: the comment audit of 2026-11-21

## Problem

`build_response` in `monet/src/handler/serve_dir.rs` reads the whole file with
`file.read_to_end(..)` before it responds, and unwraps the result. A large file takes as much memory
as its size for every request that serves it, and a read error panics.

The deleted comment read: "Load file all at once into buffer, not good for big files. Room for
improve to use stream".

## Proposed fix

Stream the file as the response body in chunks of `buf_chunk_size`, and turn read errors into a 500
response instead of a panic.
