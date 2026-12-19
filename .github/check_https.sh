build https-http2
tally() { curl -sZ "$@" | sort | uniq -c; }

start
expect '24 HTTP/2.0 from port' tally -k 'https://localhost:9443/slow/[1-24]'
expect 'HTTP/1.1 from port' tally -k --http1.1 'https://localhost:9443/slow/[1-24]'
expect '24 HTTP/2.0 from port' tally --http2-prior-knowledge 'http://localhost:9527/slow/[1-24]'
expect '</html>' curl -sk https://localhost:9443
expect '</html>' curl -s http://localhost:9527
stop

# A certificate of our own.
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost \
    -addext 'subjectAltName=DNS:localhost' -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>/dev/null
export TLS_CERT=$tmp/cert.pem TLS_KEY=$tmp/key.pem
start
expect '</html>' curl -s --cacert "$tmp/cert.pem" https://localhost:9443
