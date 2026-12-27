Sets how large a request's headers may be, all together, in bytes.

A request with larger ones gets `431 Request Header Fields Too Large`. Raise it for clients that
send large cookies or tokens, or lower it to save memory. Without it, the limit is about 400 KB for
HTTP/1.1, which is also as high as it goes, and 16 KB for HTTP/2. HTTP/1.1 also counts the request
line, and HTTP/2 adds 32 bytes for each header.
