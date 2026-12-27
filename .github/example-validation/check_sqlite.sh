build sqlite-minijinja-htmx-template
# Not the `todos.db` in this folder, which may hold real todos from trying the app.
export TODO_DB=$tmp/todos.db
printf 'Buy milk\n\nCall mom\nWater the plants\n' >"$tmp/todos.txt"
printf 'Todo %s\n' {1..501} >"$tmp/too-many.txt"

start
expect 'Nothing to show.' curl 127.0.0.1:9527
expect '3 items left' curl -F "file=@$tmp/todos.txt" 127.0.0.1:9527/import
expect 'at most 500 todos' curl -F "file=@$tmp/too-many.txt" 127.0.0.1:9527/import
expect '3 items left' curl 127.0.0.1:9527

# What the page's buttons send.
expect '4 items left' curl -d title=Read 127.0.0.1:9527/todos
expect '<span>Write</span>' curl -X PUT -d title=Write 127.0.0.1:9527/todos/4
expect '3 items left' curl -X POST 127.0.0.1:9527/todos/4/toggle
expect '2 items left' curl -X DELETE 127.0.0.1:9527/todos/1
expect 'Call mom' curl 127.0.0.1:9527
