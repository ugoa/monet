# 11. `ServeDir` rules

- Status: Accepted
- Date: 2026-11-21

## Decision

- `ServeDir` and `ServeFile` are ported from tower-http and adapted to monet: they are handlers
  rather than tower services. They stream each file one chunk at a time, 256 KiB by default, so a
  response holds about one chunk in memory whatever the file size. A read error after the headers
  are sent ends the body early, because the status can no longer change.
- Files are read at a position, into a buffer that is handed over and returned, through the file
  API of the runtime that monet runs on. compio reads that way natively, and tokio reads in its
  blocking pool. So `ServeDir` works on both runtimes, and a range only needs a starting position.
  Bodies and files don't need to be `Send`, because each connection stays on its worker thread.
- `Router::serve_dir(prefix, serve_dir)` registers `{prefix}`, `{prefix}/` and `{prefix}/{*tail}`
  as `GET` routes, so `/assets` and `/assets/` reach the directory as well as the files under it.
  A trailing slash on the prefix is ignored, and a prefix of `/` registers `/` and `/{*tail}`. The
  router handles the method as for any route: `HEAD` is served by `GET`, and other methods get a
  405 with `Allow: GET, HEAD`.
- When a router with `serve_dir("/", ..)` is nested at `/app` or `/app/`, its root answers at both
  `/app` and `/app/`, so the redirect from `/app` always reaches the index. A plain `/` route keeps
  a single URL when nested, because serving one page at two URLs breaks relative links and lets
  requests slip past middleware that compares paths. The two forms are separate routes with
  copied layers, so a later `wrap` runs once on each.
- A mounted `ServeDir` takes the file path from the matched tail, and a `ServeDir` used directly as
  a handler takes it from the full URI path. The URI is never rewritten, so the trailing-slash
  redirect is built from the full request path and query, and stays correct at any nesting depth
  and with parameters in the prefix.
- Each decoded segment of a request path must consist only of normal path components, which
  rejects `..`, roots and Windows prefixes such as `/foo/c:/bar`. This follows the fix for the same
  problem in tower-http.
- Opening a path that contains a NUL byte fails with `InvalidInput`, which is the only case in
  which it does. That case is reported as an invalid file name.
- A request for a directory serves its `index.html` when appending `index.html` is turned on, and
  is reported as not found otherwise. Without a trailing slash, the request is redirected to the
  path with one, unless that redirect is turned off.
- Responses carry `ETag` and `Last-Modified`. Preconditions are evaluated in the order that RFC 9110
  §13.2.2 gives: `If-Match`, `If-Unmodified-Since`, `If-None-Match` and `If-Modified-Since`. A
  failed `If-Match` or `If-Unmodified-Since` gives a 412, and a matching `If-None-Match` or an
  unmodified `If-Modified-Since` gives a 304.
- A single byte range gives a 206, and `If-Range` drops the range when its validator doesn't match.
  Multiple ranges give a 416 unless they are configured to be ignored, in which case the whole file
  is served. An unsatisfiable range gives a 416 with `Content-Range: bytes */<size>`, and so does
  a reversed range such as `bytes=3-1`, even among several ranges that are configured to be
  ignored. On an empty file, `bytes=0-` gives a 416, but a suffix range such as `bytes=-5` is
  ignored and the empty file gets a 200, because the spec counts it as satisfiable. The `bytes`
  unit matches in any case, and a `Range` header with any other unit is ignored. A HEAD request
  ignores `Range` and gets the headers of the full file, because ranges are only defined for GET.
- Precompressed files are opt-in per encoding. The encoding is negotiated from `Accept-Encoding`,
  the uncompressed file is served when no precompressed variant exists, and `Vary:
  accept-encoding` is sent whenever precompression is configured.
- A missing file, a path that fails validation, an invalid file name, and the I/O errors
  `NotFound`, `PermissionDenied`, `ENOTDIR` and `ENAMETOOLONG` go to the `ServeDir`'s fallback, or
  get a 404 without one. The fallback is a monet handler: it receives the original request and the
  worker's states. Redirects, 304, 412, 416 and other I/O errors, which get a 500, never reach it.
- The router's own fallback never handles a path under a mount, because the mount's route has
  already matched. An app that wants the same response in both places passes the same handler to
  both.
- `ServeDir` answers methods other than `GET` and `HEAD` with a 405 and `Allow: GET, HEAD` itself,
  for when it is used directly as a handler.

## Consequences

- The startup check of missing states doesn't cover the fallback's states yet.
- Windows reserved device names such as `CON` are not rejected.
- A file that shrinks between reading its metadata and reading its contents gives a body shorter
  than its `Content-Length`.
