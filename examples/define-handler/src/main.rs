//! curl 0.0.0.0:9527/
//! curl 0.0.0.0:9527/fn
//! curl 0.0.0.0:9527/fn-with-state
//! curl 0.0.0.0:9527/fn-with-states
//! curl 0.0.0.0:9527/closure
//! curl 0.0.0.0:9527/closure-with-state
//! curl 0.0.0.0:9527/custom

use monet::{
    Endpoint, IntoResponse, Request, Router, StateSet, get, handler::ResponseFuture,
};

struct Config {
    name: &'static str,
}

struct Greeting(&'static str);

async fn hello(_req: Request) -> &'static str {
    "Hello, monet!"
}

async fn plain(req: Request) -> String {
    format!("you asked for {}", req.uri().path())
}

async fn with_state(_req: Request, config: &Config) -> String {
    format!("app: {}", config.name)
}

async fn with_states(_req: Request, greeting: &Greeting, config: &Config) -> String {
    format!("{} from {}", greeting.0, config.name)
}

struct Version(&'static str);

impl Endpoint for Version {
    fn call<'a>(&'a self, _states: &'a StateSet, _req: Request) -> ResponseFuture<'a> {
        Box::pin(async move { format!("version {}", self.0).into_response() })
    }
}

fn main() {
    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(hello))
            .at("/fn", get(plain))
            .at("/fn-with-state", get(with_state))
            .at("/fn-with-states", get(with_states))
            .at("/closure", get(async |_req: Request| "from a closure"))
            .at(
                "/closure-with-state",
                get(async |_req: Request, greeting: &Greeting| greeting.0),
            )
            .at("/custom", get(Version("1.0.0")));

        let states = StateSet::new()
            .add(Config { name: "monet" })
            .add(Greeting("hello"));
        (router, states)
    })
    .bind("0.0.0.0:9527")
    .run();
}
