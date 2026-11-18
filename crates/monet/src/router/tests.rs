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

    async fn request_only(_req: Request) -> &'static str {
        "request"
    }
    async fn one_state(_req: Request, _auth: &Auth) -> &'static str {
        "one state"
    }
    async fn two_states(_req: Request, _auth: &Auth, _cfg: &Config) -> &'static str {
        "two states"
    }
    // The same two states, in the other order.
    async fn two_states_swapped(_req: Request, _cfg: &Config, _auth: &Auth) -> &'static str {
        "two states, swapped"
    }

    let _router = Router::new()
        .at("/request", get(request_only))
        .at("/state", get(one_state))
        .at("/two", get(two_states))
        .at("/two-swapped", get(two_states_swapped))
        .at("/closure", get(async |_req: Request| "closure"))
        .at(
            "/closure-state",
            get(async |_req: Request, _auth: &Auth| "closure with a state"),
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
        state::StateMetadata,
    };

    struct Auth(Cell<u32>);
    struct Visits(Cell<u32>);
    struct Config(&'static str);
    struct Audit(Cell<u32>);

    async fn login(_req: Request, auth: &Auth) -> String {
        auth.0.set(auth.0.get() + 1);
        format!("login #{}", auth.0.get())
    }
    async fn who(_req: Request, auth: &Auth) -> String {
        format!("{} login(s)", auth.0.get())
    }
    // Two states in one handler.
    async fn banner(_req: Request, cfg: &Config, visits: &Visits) -> String {
        format!("{} after {} visit(s)", cfg.0, visits.0.get())
    }

    // Middleware `async fn`s: one with a state, one with two. The chain comes right after the request.
    async fn count_visits(req: Request, chain: Chain<'_>, visits: &Visits) -> Response {
        visits.0.set(visits.0.get() + 1);
        chain.next(req).await
    }
    async fn tag(req: Request, chain: Chain<'_>, cfg: &Config, visits: &Visits) -> Response {
        let mut resp = chain.next(req).await;
        let value = format!("{}-{}", cfg.0, visits.0.get());
        resp.headers_mut()
            .insert("x-tag", HeaderValue::from_str(&value).unwrap());
        resp
    }

    // A middleware type: it looks its state up itself, and says so in `need`.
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

        fn need(&self, out: &mut Vec<StateMetadata>) {
            out.push(StateMetadata::of::<Audit>());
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
        async fn fallback(_req: Request, _cfg: &Config) -> &'static str {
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

    #[test]
    fn the_order_of_the_states_does_not_matter() {
        // The same two states, listed in both orders, by a handler and by a middleware.
        async fn forward(_req: Request, auth: &Auth, cfg: &Config) -> String {
            format!("{}:{}", auth.0.get(), cfg.0)
        }
        async fn backward(_req: Request, cfg: &Config, auth: &Auth) -> String {
            format!("{}:{}", auth.0.get(), cfg.0)
        }
        async fn mw_forward(req: Request, chain: Chain<'_>, auth: &Auth, cfg: &Config) -> Response {
            let mut resp = chain.next(req).await;
            resp.headers_mut().insert(
                "x-forward",
                HeaderValue::from_str(&format!("{}:{}", auth.0.get(), cfg.0)).unwrap(),
            );
            resp
        }
        async fn mw_backward(
            req: Request,
            chain: Chain<'_>,
            cfg: &Config,
            auth: &Auth,
        ) -> Response {
            let mut resp = chain.next(req).await;
            resp.headers_mut().insert(
                "x-backward",
                HeaderValue::from_str(&format!("{}:{}", auth.0.get(), cfg.0)).unwrap(),
            );
            resp
        }

        let router = Router::new()
            .at("/forward", get(forward))
            .at("/backward", get(backward))
            .wrap_by(mw_forward)
            .wrap_by(mw_backward);
        let states = StateSet::new().with(Auth(Cell::new(7))).with(Config("c"));
        router.validate(&states).unwrap();

        compio::runtime::Runtime::new().unwrap().block_on(async {
            for uri in ["/forward", "/backward"] {
                let resp = router.dispatch(&states, request(uri)).await;
                assert_eq!(resp.headers().get("x-forward").unwrap(), "7:c");
                assert_eq!(resp.headers().get("x-backward").unwrap(), "7:c");
                let body = resp.into_body().collect().await.unwrap().to_bytes();
                assert_eq!(body, "7:c".as_bytes());
            }
        });
    }

    // 16 different state types.
    macro_rules! sixteen_states {
        ($($name:ident),+) => { $(struct $name(u32);)+ };
    }
    sixteen_states!(
        P1, P2, P3, P4, P5, P6, P7, P8, P9, P10, P11, P12, P13, P14, P15, P16
    );

    fn all_sixteen() -> StateSet {
        StateSet::new()
            .with(P1(1))
            .with(P2(2))
            .with(P3(3))
            .with(P4(4))
            .with(P5(5))
            .with(P6(6))
            .with(P7(7))
            .with(P8(8))
            .with(P9(9))
            .with(P10(10))
            .with(P11(11))
            .with(P12(12))
            .with(P13(13))
            .with(P14(14))
            .with(P15(15))
            .with(P16(16))
    }

    // A handler with 16 states.
    #[allow(clippy::too_many_arguments)]
    async fn sum_of_sixteen(
        _req: Request,
        p1: &P1,
        p2: &P2,
        p3: &P3,
        p4: &P4,
        p5: &P5,
        p6: &P6,
        p7: &P7,
        p8: &P8,
        p9: &P9,
        p10: &P10,
        p11: &P11,
        p12: &P12,
        p13: &P13,
        p14: &P14,
        p15: &P15,
        p16: &P16,
    ) -> String {
        let sum = p1.0
            + p2.0
            + p3.0
            + p4.0
            + p5.0
            + p6.0
            + p7.0
            + p8.0
            + p9.0
            + p10.0
            + p11.0
            + p12.0
            + p13.0
            + p14.0
            + p15.0
            + p16.0;
        sum.to_string()
    }

    // A middleware with 16 states, in the opposite order.
    #[allow(clippy::too_many_arguments)]
    async fn product_of_sixteen_sums(
        req: Request,
        chain: Chain<'_>,
        p16: &P16,
        p15: &P15,
        p14: &P14,
        p13: &P13,
        p12: &P12,
        p11: &P11,
        p10: &P10,
        p9: &P9,
        p8: &P8,
        p7: &P7,
        p6: &P6,
        p5: &P5,
        p4: &P4,
        p3: &P3,
        p2: &P2,
        p1: &P1,
    ) -> Response {
        let sum = p1.0
            + p2.0
            + p3.0
            + p4.0
            + p5.0
            + p6.0
            + p7.0
            + p8.0
            + p9.0
            + p10.0
            + p11.0
            + p12.0
            + p13.0
            + p14.0
            + p15.0
            + p16.0;
        let mut resp = chain.next(req).await;
        resp.headers_mut()
            .insert("x-sum", HeaderValue::from_str(&sum.to_string()).unwrap());
        resp
    }

    #[test]
    fn a_handler_and_a_middleware_can_take_sixteen_states() {
        let router = Router::new()
            .at("/sum", get(sum_of_sixteen))
            .wrap_by(product_of_sixteen_sums);
        let states = all_sixteen();
        router.validate(&states).unwrap();

        compio::runtime::Runtime::new().unwrap().block_on(async {
            let resp = router.dispatch(&states, request("/sum")).await;
            assert_eq!(resp.headers().get("x-sum").unwrap(), "136"); // 1 + 2 + .. + 16
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(body, "136".as_bytes());
        });
    }

    #[test]
    fn all_sixteen_missing_states_are_reported() {
        let router = Router::new().at("/sum", get(sum_of_sixteen));
        let message = router.validate(&StateSet::new()).unwrap_err();

        for n in 1..=16 {
            assert!(
                message.contains(&format!("P{n}`")),
                "P{n} is missing from:\n{message}"
            );
        }
    }
}
