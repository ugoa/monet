# Serve a Static Directory

Serves the folders in `public/`: a static site at the root, versioned docs, a single-page app and
downloads, next to ordinary routes. `Compression` compresses the files that have no precompressed
copy, for clients that accept it.

## Usage

```sh
cargo run -p serve-static-dir
```

The server listens on `127.0.0.1:9527`.

## Try it

The static site, with caching and compression:

```sh
curl -i 127.0.0.1:9527/                                 # site/index.html, with Cache-Control from a middleware
curl 127.0.0.1:9527/about                               # site/about.html, through `html_as_default_extension`
curl -i -H 'accept-encoding: br' 127.0.0.1:9527/style.css # content-encoding: br, from style.css.br
curl -s -D - -o /dev/null -H 'accept-encoding: zstd' 127.0.0.1:9527/style.css
                                                        # no style.css.zst, so compressed on the fly
curl -s -D - -o /dev/null -H 'accept-encoding: gzip' 127.0.0.1:9527/
                                                        # index.html compressed on the fly, with a weak ETag
curl -I 127.0.0.1:9527/style.css                        # HEAD: the headers and an ETag, no body
curl -i -H 'if-none-match: "<etag>"' 127.0.0.1:9527/style.css # 304, with the ETag from the HEAD
curl -i -X POST 127.0.0.1:9527/style.css                # 405, with Allow: GET, HEAD
```

Versioned docs:

```sh
curl -i 127.0.0.1:9527/docs/v1                          # 307 to /docs/v1/
curl 127.0.0.1:9527/docs/v1/                            # docs/index.html
curl 127.0.0.1:9527/docs/v2/guide.html
curl 127.0.0.1:9527/docs/v2/missing.html                # 404 from the fallback, which reads {version}
```

A single-page app:

```sh
curl -i 127.0.0.1:9527/app                              # 307 to /app/
curl 127.0.0.1:9527/app/settings/profile                # spa/index.html, from the ServeFile fallback
curl 127.0.0.1:9527/app/app.js
```

Downloads:

```sh
curl -i -H 'range: bytes=0-15' 127.0.0.1:9527/downloads/notes.txt # 206, the first 16 bytes
curl 127.0.0.1:9527/downloads/                          # 404 from the fallback: no index for directories
```

Ordinary routes and single files:

```sh
curl 127.0.0.1:9527/api/health                          # an ordinary route next to the root mount
curl 127.0.0.1:9527/robots.txt                          # a single file, from ServeFile
curl -i 127.0.0.1:9527/%2e%2e/Cargo.toml                # 404: paths can't leave the folder
```
