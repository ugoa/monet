# Render View Templates

A small recipe book, with read-only HTML pages rendered from Jinja templates by `View`. Each page
passes its variables to the template in one of the three forms of `context!`.

## Usage

```sh
cargo run -p render-view-template
# or on compio
cargo run -p render-view-template --features compio-rt
```

Then open http://localhost:9527 in a browser. The server listens on `127.0.0.1:9527`.

## The three forms of `context!`

| Page                   | Call                                                   | The template reads             |
|------------------------|--------------------------------------------------------|--------------------------------|
| `/`                    | `context! { title: "Recipes", recipes: RECIPES }`      | `{{ title }}`, `{{ recipes }}` |
| `/recipes/{slug}`      | `context! { recipe }`                                  | `{{ recipe.title }}`           |
| `/recipes/{slug}/card` | `context! { ..recipe }`                                | `{{ title }}`, `{{ steps }}`   |

- `name: value` passes any value under the name before it.
- A name alone passes the Rust variable of that name, under the same name.
- `..value` passes each field of a struct as its own variable.

A value can be anything that implements `serde::Serialize`, which the `Recipe` struct derives
here.

## Try it

```sh
curl 127.0.0.1:9527/
curl 127.0.0.1:9527/recipes/pancakes
curl 127.0.0.1:9527/recipes/mac-and-cheese/card
curl -i 127.0.0.1:9527/recipes/nope   # 404 Not Found
```

A template's name is its path from `templates/`, with `/` between folders. The card is
`templates/recipe/card.html`, so the handler renders `"recipe/card.html"`. Names inside a template
work the same way, so the card still extends `"base.html"`, not `"../base.html"`.

All templates extend `base.html`. Values get escaped in `.html` templates, so the title
"Mac & Cheese" turns into `Mac &amp; Cheese` in the page.
