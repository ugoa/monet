# Response Compression

`Compression` compresses responses with the best encoding that the client accepts in
`Accept-Encoding`: Brotli, Zstandard, gzip or deflate. It leaves alone small bodies and types that
are compressed already, such as images.

## Usage

```sh
cargo run -p response-compression
# or on compio
cargo run -p response-compression --features compio
```

The server listens on `127.0.0.1:9527`.

| Route       | Body                    | Compressed |
| ----------- | ----------------------- | ---------- |
| `/report`   | 48,000 bytes of text    | yes        |
| `/readings` | a JSON array            | yes        |
| `/hello`    | 14 bytes of text        | no, smaller than `min_size` (1024 bytes) |
| `/image`    | 8 KiB of `image/png`    | no, images are compressed already |

## Verify it with curl

The headers show the encoding. A compressed response has `content-encoding` and
`vary: accept-encoding`, and no `content-length`, because the server doesn't know the compressed
size until it's done:

```sh
curl -s -D - -o /dev/null -H 'accept-encoding: br' 127.0.0.1:9527/report
```

Compare the number of bytes that each encoding sends:

```sh
for e in identity gzip deflate br zstd; do
    printf '%-9s' $e
    curl -s -o /dev/null -w '%{size_download}\n' -H "accept-encoding: $e" 127.0.0.1:9527/report
done
```

Decode the body to see that it's the same text. curl doesn't decode it unless you ask, so pipe it
to the decoder of its encoding:

```sh
curl -s -H 'accept-encoding: gzip' 127.0.0.1:9527/report | gunzip | head -3
curl -s -H 'accept-encoding: zstd' 127.0.0.1:9527/readings | zstd -dc
curl -s -H 'accept-encoding: br' 127.0.0.1:9527/report | brotli -d | cmp - <(curl -s 127.0.0.1:9527/report) && echo identical
curl -s --compressed 127.0.0.1:9527/readings             # curl picks an encoding and decodes it
```

The client's preference decides between encodings. With equal weights, the server prefers
Brotli:

```sh
curl -s -D - -o /dev/null -H 'accept-encoding: gzip;q=1, br;q=0.5' 127.0.0.1:9527/report  # gzip
curl -s -D - -o /dev/null -H 'accept-encoding: gzip, br' 127.0.0.1:9527/report            # br
```

The responses that stay uncompressed keep their `content-length`:

```sh
curl -s -D - -o /dev/null -H 'accept-encoding: gzip' 127.0.0.1:9527/hello
curl -s -D - -o /dev/null -H 'accept-encoding: gzip' 127.0.0.1:9527/image
```

## Verify it in a browser

Open http://127.0.0.1:9527/report and the network panel of the developer tools. The response
headers show `content-encoding`, and the panel shows the bytes sent next to the size of the text.
