use monet::http::StatusCode;
use monet::{
    Page, Path, Rendered, Request, Router, State, View, context, response::Result, router::get,
};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct Recipe {
    slug: &'static str,
    title: &'static str,
    minutes: u32,
    serves: u32,
    ingredients: &'static [&'static str],
    steps: &'static [&'static str],
}

static RECIPES: &[Recipe] = &[
    Recipe {
        slug: "pancakes",
        title: "Pancakes",
        minutes: 20,
        serves: 4,
        ingredients: &["200 g flour", "2 eggs", "300 ml milk", "1 pinch of salt"],
        steps: &[
            "Whisk the flour, eggs, milk and salt into a smooth batter.",
            "Rest the batter for 10 minutes.",
            "Fry thin pancakes in a hot, buttered pan, 1 minute a side.",
        ],
    },
    Recipe {
        slug: "mac-and-cheese",
        title: "Mac & Cheese",
        minutes: 30,
        serves: 2,
        ingredients: &[
            "200 g macaroni",
            "150 g cheddar",
            "250 ml milk",
            "1 tbsp butter",
        ],
        steps: &[
            "Boil the macaroni until just tender.",
            "Melt the butter, add the milk, then stir in the cheese until smooth.",
            "Mix the sauce into the macaroni.",
        ],
    },
];

#[derive(Deserialize)]
struct Slug {
    slug: String,
}

fn find(req: &Request) -> Result<&'static Recipe> {
    let Path(Slug { slug }) = req.path()?;
    RECIPES
        .iter()
        .find(|recipe| recipe.slug == slug)
        .ok_or_else(|| StatusCode::NOT_FOUND.into())
}

// `name: value` pairs: each value gets the name before it.
async fn index(_req: Request, view: &View) -> Page {
    view.render(
        "index.html",
        context! { title: "Recipes", recipes: RECIPES },
    )
}

// A name alone passes the variable of that name: the template reads `recipe.title`.
async fn recipe(req: Request, view: &View) -> Result<Rendered> {
    let recipe = find(&req)?;
    Ok(view.render("recipe.html", context! { recipe })?)
}

// `..recipe` passes each field as its own variable: the template reads `title`.
async fn card(req: Request, view: &View) -> Result<Rendered> {
    let recipe = find(&req)?;
    Ok(view.render("recipe/card.html", context! { ..recipe })?)
}

fn main() {
    tracing_subscriber::fmt().init();

    let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));
    monet::Server::new(move || {
        let router = Router::new()
            .at("/", get(index))
            .at("/recipes/{slug}", get(recipe))
            .at("/recipes/{slug}/card", get(card));
        (router, State::new().add(view.clone()))
    })
    .bind("127.0.0.1:9527")
    .run();
}
