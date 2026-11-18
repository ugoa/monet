use http::{HeaderValue, StatusCode};

use crate::{Chain, Request, Response, Router, get, post};

#[test]
#[should_panic(expected = "Overlapping route. Cannot add two endpoints that both handle `GET`")]
fn merge_test1() {
    let app5 = Router::new().at("/hi", get(hello));
    let app6 = Router::new().at("/hi", get(hi));
    app5.merge(app6);
}

#[test]
#[should_panic(expected = "Cannot merge two `Route`s of same path that both have a fallback")]
fn merge_test2() {
    let app3 = Router::new().at("/hello", get(hello).any(no_support));
    let app4 = Router::new().at("/hello", post(hi).any(no_support));
    app3.merge(app4);
}

#[test]
#[should_panic(expected = "Cannot merge two `Router`s that both have a fallback")]
fn merge_test3() {
    let app1 = Router::new().at("/hello", get(hello)).catch(notfound);
    let app2 = Router::new().at("/hi", get(hi)).catch(notfound);
    app1.merge(app2);
}

async fn hello(_req: Request) -> &'static str {
    "hello"
}

async fn hi(_req: Request) -> &'static str {
    "hello"
}

async fn notfound(_req: Request) -> (StatusCode, &'static str) {
    (StatusCode::NOT_FOUND, "Page not Found")
}

async fn no_support(_req: Request) -> String {
    format!("No support for {} METHOD at this route", _req.method())
}

#[test]
fn wrap_by_middleware_ok() {
    Router::new().at("/", get(hello)).wrap_by(middleware_api);
}

async fn middleware_api(req: Request, chain: Chain<'_>) -> Response {
    let mut resp = chain.next(req).await;
    resp.headers_mut()
        .insert("mark", HeaderValue::from_static("modified"));
    resp
}

#[test]
fn nest_route_ok() {
    let app1 = Router::new().at("/world", get(hello)).catch(notfound);
    Router::new().nest("/hello", app1);
}

#[test]
fn endpoint_forms_ok() {
    struct Auth;
    struct Config;

    async fn nothing() -> &'static str {
        "nothing"
    }
    async fn request_only(_req: Request) -> &'static str {
        "request"
    }
    async fn one_state(_auth: &Auth) -> &'static str {
        "state"
    }
    async fn two_states(_cfg: &Config, _auth: &Auth) -> &'static str {
        "two states"
    }
    async fn request_and_state(_req: Request, _auth: &Auth) -> &'static str {
        "request and state"
    }
    async fn request_and_two_states(_req: Request, _auth: &Auth, _cfg: &Config) -> &'static str {
        "request and two states"
    }

    let _router = Router::new()
        .at("/nothing", get(nothing))
        .at("/request", get(request_only))
        .at("/state", get(one_state))
        .at("/two", get(two_states))
        .at("/both", get(request_and_state))
        .at("/both-two", get(request_and_two_states))
        .at("/closure", get(async || "closure"))
        .at(
            "/closure-state",
            get(async |_auth: &Auth| "closure with a state"),
        );
}

mod states {
    use std::cell::Cell;

    use bytes::Bytes;
    use http::{HeaderMap, HeaderValue, Method, Version};
    use http_body_util::{BodyExt, Full};

    use crate::{
        CatchPanic, Chain, Middleware, Request, Response, Router, StateSet,
        body::Body,
        get,
        handler::ResponseFuture,
        request::{Extensions, Parts},
        state::Need,
    };

    struct Auth(Cell<u32>);
    struct Visits(Cell<u32>);
    struct Config(&'static str);
    struct Audit(Cell<u32>);

    async fn login(auth: &Auth) -> String {
        auth.0.set(auth.0.get() + 1);
        format!("login #{}", auth.0.get())
    }
    async fn who(_req: Request, auth: &Auth) -> String {
        format!("{} login(s)", auth.0.get())
    }
    // Two states in one handler.
    async fn banner(cfg: &Config, visits: &Visits) -> String {
        format!("{} after {} visit(s)", cfg.0, visits.0.get())
    }

    // Middleware `async fn`s: one with a state, one with two.
    async fn count_visits(req: Request, visits: &Visits, chain: Chain<'_>) -> Response {
        visits.0.set(visits.0.get() + 1);
        chain.next(req).await
    }
    async fn tag(req: Request, cfg: &Config, visits: &Visits, chain: Chain<'_>) -> Response {
        let mut resp = chain.next(req).await;
        let value = format!("{}-{}", cfg.0, visits.0.get());
        resp.headers_mut()
            .insert("x-tag", HeaderValue::from_str(&value).unwrap());
        resp
    }

    // A middleware type: it looks its state up itself, and says so in `requires`.
    struct AuditMw;
    impl Middleware for AuditMw {
        fn transform<'a>(
            &'a self,
            states: &'a StateSet,
            req: Request,
            chain: Chain<'a>,
        ) -> ResponseFuture<'a> {
            Box::pin(async move {
                let audit = states.expect::<Audit>();
                audit.0.set(audit.0.get() + 10);
                chain.next(req).await
            })
        }

        fn requires(&self, out: &mut Vec<Need>) {
            out.push(Need::of::<Audit>());
        }
    }

    // A module is an ordinary function that returns a `Router`.
    fn auth_router() -> Router {
        Router::new().at("/login", get(login)).at("/who", get(who))
    }

    fn request(uri: &str) -> Request {
        Request {
            body: Body::new(Full::new(Bytes::new())),
            head: Parts {
                method: Method::GET,
                uri: uri.parse().unwrap(),
                version: Version::HTTP_11,
                headers: HeaderMap::new(),
            },
            extensions: Extensions::default(),
        }
    }

    fn all_states() -> StateSet {
        StateSet::new()
            .with(Auth(Cell::new(0)))
            .with(Visits(Cell::new(0)))
            .with(Config("hello"))
            .with(Audit(Cell::new(0)))
    }

    #[test]
    fn states_are_found_by_type() {
        let states = StateSet::new().with(Auth(Cell::new(1))).with(Config("c"));

        assert_eq!(states.len(), 2);
        assert!(states.contains::<Auth>() && states.contains::<Config>());
        assert!(!states.contains::<Visits>());
        assert_eq!(states.expect::<Auth>().0.get(), 1);
        assert_eq!(states.expect::<Config>().0, "c");
        assert!(states.get::<Visits>().is_none());
    }

    #[test]
    #[should_panic(expected = "was added twice")]
    fn the_same_state_type_can_not_be_added_twice() {
        let _ = StateSet::new().with(Config("a")).with(Config("b"));
    }

    #[test]
    #[should_panic(expected = "no state of type")]
    fn expect_panics_for_a_missing_state() {
        StateSet::new().with(Config("a")).expect::<Visits>();
    }

    #[test]
    fn flat_states_work_through_a_router() {
        let router = Router::new()
            .at("/banner", get(banner))
            .nest("/auth", auth_router())
            .wrap_by(count_visits) // a middleware with one state
            .wrap_by(tag) // a middleware with two states
            .wrap_by(AuditMw) // a middleware type
            .wrap_by(CatchPanic); // a built-in middleware, and no states at all
        let states = all_states();
        router.validate(&states).expect("all states are there");

        compio::runtime::Runtime::new().unwrap().block_on(async {
            let mut seen = Vec::new();
            for uri in ["/banner", "/auth/login", "/auth/login", "/auth/who"] {
                let resp = router.dispatch(&states, request(uri)).await;
                let tag = resp
                    .headers()
                    .get("x-tag")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                let body = resp.into_body().collect().await.unwrap().to_bytes();
                seen.push((String::from_utf8(body.to_vec()).unwrap(), tag));
            }

            // The handler of the first request already sees the visit that the middleware counted.
            assert_eq!(
                seen[0],
                ("hello after 1 visit(s)".to_string(), "hello-1".to_string())
            );
            assert_eq!(seen[1], ("login #1".to_string(), "hello-2".to_string()));
            assert_eq!(seen[2], ("login #2".to_string(), "hello-3".to_string()));
            assert_eq!(seen[3], ("2 login(s)".to_string(), "hello-4".to_string()));
            assert_eq!(states.expect::<Audit>().0.get(), 40);
        });
    }

    #[test]
    fn modules_can_be_merged_and_nested_without_any_state_type() {
        let router = Router::new()
            .merge(Router::new().at("/banner", get(banner)))
            .nest("/a", auth_router())
            .nest("/b", auth_router()); // the same module twice, under two prefixes
        router.validate(&all_states()).unwrap();
    }

    #[test]
    fn validate_reports_everything_that_is_missing() {
        async fn fallback(_cfg: &Config) -> &'static str {
            "not found"
        }

        let router = Router::new()
            .at("/banner", get(banner)) // needs Config and Visits
            .nest("/auth", auth_router()) // needs Auth, on two routes
            .catch(fallback) // needs Config
            .wrap_by(AuditMw) // needs Audit, shared by every route
            .wrap_by(count_visits); // needs Visits

        // Only `Auth` is there.
        let states = StateSet::new().with(Auth(Cell::new(0)));
        let message = router.validate(&states).unwrap_err();

        for expected in [
            "handler `",
            "banner",
            "fallback",
            "needs the state `",
            "Config",
            "Visits",
            "Audit",
            "middleware `",
            "AuditMw",
            "count_visits",
            "the states of this worker are: [",
            "Auth]",
        ] {
            assert!(
                message.contains(expected),
                "`{expected}` is missing from:\n{message}"
            );
        }
        // `Auth` is there, so no handler is reported for it.
        assert!(!message.contains("`login` needs"), "{message}");
        // A middleware that wraps many routes is reported once.
        assert_eq!(message.matches("AuditMw").count(), 1, "{message}");

        // With every state present there is nothing to report.
        router.validate(&all_states()).unwrap();
    }
}
