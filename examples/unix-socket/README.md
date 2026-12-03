# Unix Socket

A server on a Unix socket instead of a TCP port, as behind a reverse proxy on the same machine.
Only programs on this machine can connect, through the socket's file.

## Usage

```sh
cargo run -p unix-socket
# or on compio
cargo run -p unix-socket --features compio
```

The server listens on `/tmp/monet.sock`. Press Ctrl-C to stop it, which removes the file.

## Try it

```sh
curl --unix-socket /tmp/monet.sock http://localhost/    # the request has no peer address
ls -l /tmp/monet.sock                                   # the socket's file, type `s`
```

## Behind a reverse proxy

A reverse proxy forwards to the socket instead of a port, for example with nginx:

```nginx
proxy_pass http://unix:/tmp/monet.sock;
```

To choose who may connect, put the socket in a directory that only those users can enter.
