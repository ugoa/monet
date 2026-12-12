use monet::{Handler, IntoResponse, Request, ResponseFut, Router, State, router::get};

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

impl Handler for Version {
    fn call<'a>(&'a self, _req: Request, _state: &'a State) -> ResponseFut<'a> {
        Box::pin(async move { format!("version {}", self.0).into_response() })
    }
}

fn main() {
    tracing_subscriber::fmt().init();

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

        let state = State::new()
            .add(Config { name: "monet" })
            .add(Greeting("hello"));
        (router, state)
    })
    .bind("127.0.0.1:9527")
    .run();
}
