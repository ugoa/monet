# Cookies

Two common uses of cookies: a login session, where the cookie holds a random id and the server
keeps the rest, and a theme preference, where the cookie holds the value itself. `Csrf` keeps
forms on other sites from posting to the routes in the user's name. The page is the template
`templates/index.html`.

For the basics, see `parse-request`, which reads cookies, and `build-response`, which sets and
deletes them.

## Usage

```sh
cargo run -p cookies
# or on compio
cargo run -p cookies --features compio-rt
```

The server listens on `127.0.0.1:9527`.

## Try it in a browser

Open http://127.0.0.1:9527, log in with any name, and change the theme. The developer tools list
both cookies, under Application or Storage. Reload the page, and the server still knows you.
Restart the server, and you are logged out, because it keeps the sessions in memory, but the theme
stays.

## Try it with curl

`-c` saves the cookies that the server sets to a file, and `-b` sends them back:

```sh
curl -i 127.0.0.1:9527/me                                          # 401, no session
curl -i -c jar.txt -d user=ada 127.0.0.1:9527/login                # 303, with Set-Cookie: session=...
curl -b jar.txt 127.0.0.1:9527/me                                  # ada
curl -i -b 'session=guess' 127.0.0.1:9527/me                       # 401, no such session

curl -i -b jar.txt -c jar.txt -d theme=dark 127.0.0.1:9527/theme   # 303, with Set-Cookie: theme=dark
curl -s -b jar.txt 127.0.0.1:9527/ | grep color-scheme             # dark

cp jar.txt old.txt
curl -i -b jar.txt -c jar.txt -X POST 127.0.0.1:9527/logout        # 303, and the cookie is deleted
curl -i -b old.txt 127.0.0.1:9527/me                               # 401, a copy of the cookie is useless
rm jar.txt old.txt
```

The routes are wrapped in `Csrf`, so a form on another site can't post to them in the user's
name. A browser marks such a request with `Sec-Fetch-Site: cross-site`:

```sh
curl -i -H 'sec-fetch-site: cross-site' -d theme=dark 127.0.0.1:9527/theme   # 403
curl -i -H 'origin: https://evil.example' -d theme=dark 127.0.0.1:9527/theme  # 403, from an old browser
```

`allow_origins` trusts pages on other sites that you own, here a sign-in page on
`https://accounts.example.com`:

```sh
curl -i -H 'sec-fetch-site: cross-site' -H 'origin: https://accounts.example.com' \
  -d user=ada 127.0.0.1:9527/login                                 # 303, with Set-Cookie: session=...
```
