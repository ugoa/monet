# ServeDir's conditional requests compare times imprecisely

- Labels: bug
- Found by: the comment audit of 2026-11-21; the comment on `If-Unmodified-Since` contradicted the
  code

## Problem

`open_file` in `monet/src/handler/serve_dir.rs` compares a file's modification time, which has
sub-second precision, with HTTP dates, which have whole seconds:

- `If-Modified-Since`: `last_modified <= since`. A file modified at 10.5 s, with the date 10 s from
  its own `Last-Modified`, fails the check, so a client almost never gets a 304.
- `If-Unmodified-Since`: `last_modified.is_none_or(|this| this >= since)` answers 412 when the times
  are equal, which RFC 9110 treats as unmodified, and also when the file has no modification time,
  in which case the header must be ignored.

Issue 006 has to be fixed first, because both outcomes currently panic.

## Proposed fix

Truncate the modification time to whole seconds before comparing. Answer 412 only when the
modification time is later than the date, and ignore `If-Unmodified-Since` when there is no
modification time.
