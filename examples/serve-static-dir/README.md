# Serve a Static Directory

The folders in `public/`, served next to ordinary routes: a site at the root, versioned docs, a
single-page app and downloads, plus `ServeFile` for single files.

`Compression` compresses responses with the best encoding in `Accept-Encoding` (zstd, Brotli,
gzip or deflate). A file with a precompressed copy, such as `style.css.br`, is sent as it is.
Responses below `min_size`, and types that are compressed already, such as images, are left
alone.

## Usage

```sh
cargo run -p serve-static-dir
```

## Try it

```sh
curl 127.0.0.1:9527/about                                   # site/about.html
curl -I -H 'accept-encoding: br' 127.0.0.1:9527/style.css   # from style.css.br
curl -s -o /dev/null -D - -H 'accept-encoding: zstd' 127.0.0.1:9527/   # compressed on the fly
curl -i -H 'if-none-match: "<etag>"' 127.0.0.1:9527/style.css   # 304, with the ETag from above

curl 127.0.0.1:9527/docs/v2/guide.html
curl 127.0.0.1:9527/docs/v2/missing.html                    # 404, from the fallback
curl 127.0.0.1:9527/app/settings/profile                    # spa/index.html, for any app path
curl -H 'range: bytes=0-15' 127.0.0.1:9527/downloads/notes.txt   # 206, the first 16 bytes

curl 127.0.0.1:9527/api/health                              # an ordinary route
curl -i 127.0.0.1:9527/%2e%2e/Cargo.toml                    # 404: paths can't leave the folder
```
