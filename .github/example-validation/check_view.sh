build render-view-template
start
expect '<h1>Recipes</h1>' curl 127.0.0.1:9527/
expect 'Pancakes' curl 127.0.0.1:9527/recipes/pancakes
expect '<h2>Mac &amp; Cheese</h2>' curl 127.0.0.1:9527/recipes/mac-and-cheese/card
expect '<nav><a href="/">All recipes</a></nav>' curl 127.0.0.1:9527/recipes/mac-and-cheese/card
expect 'HTTP/1.1 404' curl -i 127.0.0.1:9527/recipes/nope
