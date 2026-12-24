build cookies
jar=$tmp/jar.txt
old=$tmp/old.txt

start
expect 'HTTP/1.1 401' curl -i 127.0.0.1:9527/me
expect 'set-cookie: session=' curl -i -c "$jar" -d user=ada 127.0.0.1:9527/login
expect 'ada' curl -b "$jar" 127.0.0.1:9527/me
expect 'HTTP/1.1 401' curl -i -b 'session=guess' 127.0.0.1:9527/me

expect 'set-cookie: theme=dark' curl -i -b "$jar" -c "$jar" -d theme=dark 127.0.0.1:9527/theme
expect 'color-scheme: dark' curl -s -b "$jar" 127.0.0.1:9527/

cp "$jar" "$old"
expect 'HTTP/1.1 303' curl -i -b "$jar" -c "$jar" -X POST 127.0.0.1:9527/logout
expect 'HTTP/1.1 401' curl -i -b "$old" 127.0.0.1:9527/me
expect 'color-scheme: dark' curl -s -b "$jar" 127.0.0.1:9527/
expect 'HTTP/1.1 403' curl -i -H 'sec-fetch-site: cross-site' -d theme=dark 127.0.0.1:9527/theme
expect 'HTTP/1.1 403' curl -i -H 'origin: https://evil.example' -d theme=dark 127.0.0.1:9527/theme
expect 'set-cookie: session=' curl -i -H 'sec-fetch-site: cross-site' \
    -H 'origin: https://accounts.example.com' -d user=ada 127.0.0.1:9527/login

# A restart forgets the session, but not the theme.
curl -s -c "$jar" -b "$jar" -d user=ada 127.0.0.1:9527/login
expect 'ada' curl -b "$jar" 127.0.0.1:9527/me
stop
start
expect 'HTTP/1.1 401' curl -i -b "$jar" 127.0.0.1:9527/me
expect 'color-scheme: dark' curl -s -b "$jar" 127.0.0.1:9527/
