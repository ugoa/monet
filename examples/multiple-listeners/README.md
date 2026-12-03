# Multiple Listeners

One server on several listeners: each `bind` and `bind_unix` adds one, and the workers serve the
connections of all of them.

## Usage

```sh
cargo run -p multiple-listeners
# or on compio
cargo run -p multiple-listeners --features compio
```

The server listens on `127.0.0.1:9527` for IPv4, on `[::1]:9527` for IPv6, and, on Unix, on the
socket `/tmp/monet.sock`.

## Try it

```sh
curl 127.0.0.1:9527                                      # from 127.0.0.1:<port>
curl '[::1]:9527'                                        # from [::1]:<port>
curl localhost:9527                                      # whichever of the two curl tries first
curl --unix-socket /tmp/monet.sock http://localhost/     # from a Unix socket
```

`localhost` names both addresses. Bound with `.bind("localhost:9527")`, the server would listen on
only the first one that works, so a client that tries the other couldn't connect.
