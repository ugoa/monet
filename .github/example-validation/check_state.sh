build manage-state
# Each curl goes to the other one of the two workers, so each worker gets two of the four requests.
start
expect 'hello from monet' curl 127.0.0.1:9527/
expect 'login #1 on this worker' curl 127.0.0.1:9527/auth/login
expect $'"/stats": 1}\nthis worker: 2 request(s)' curl 127.0.0.1:9527/stats
expect $'"/stats": 2}\nthis worker: 2 request(s)' curl 127.0.0.1:9527/stats
