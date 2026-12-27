# Multiple Listeners

One server on several listeners. Each `bind` and `bind_unix` adds one, and the workers serve the
connections of all of them, here `127.0.0.1:9527`, `[::1]:9527` and, on Unix, `/tmp/monet.sock`.

## Usage

```sh
cargo run -p multiple-listeners
```

## Try it

```sh
curl 127.0.0.1:9527
curl '[::1]:9527'
curl --unix-socket /tmp/monet.sock http://localhost/   # no peer address
```

`localhost` names both addresses, but `.bind("localhost:9527")` would only listen on the first one
that works. A Unix socket is handy for a reverse proxy on the same machine, such as nginx with
`proxy_pass http://unix:/tmp/monet.sock;`. The server removes the socket's file when it stops.
