# ServeDir doesn't serve precompressed files

- Labels: enhancement
- Found by: the comment audit of 2026-11-21

## Problem

The code had a `TODO` and a commented-out `precompressed_variants` field. `ServeDir` always serves
the file as it is, even when the client accepts gzip or brotli and a `.gz` or `.br` variant exists.

## Proposed fix

Add an option to look for precompressed variants that match `Accept-Encoding`, serve the first one
found with `Content-Encoding`, and add `Vary: Accept-Encoding`.
