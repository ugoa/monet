# ServeDir doesn't support range requests

- Labels: enhancement
- Found by: the comment audit of 2026-11-21

## Problem

`ServeDir` ignores the `Range` header and never sends `Accept-Ranges`, so clients can't resume
downloads or seek in media. The code had a `TODO` and a commented-out
`headers.insert(header::ACCEPT_RANGES, "bytes")`. The README's Status section also lists range
requests as unsupported.

## Proposed fix

Parse single byte ranges, answer them with 206 and `Content-Range`, answer unsatisfiable ones with
416, and send `Accept-Ranges: bytes`. This is easier once files are streamed (issue 001).
