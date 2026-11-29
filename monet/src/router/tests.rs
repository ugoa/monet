use http::{HeaderValue, StatusCode};

use crate::{Next, Request, Response, Router, get, post};

#[test]
#[should_panic(expected = "Cannot add two handlers that both handle `GET`")]
fn merge_test1() {
    let app5 = Router::new().at("/hi", get(hello));
    let app6 = Router::new().at("/hi", get(hi));
    app5.merge(app6);
}

#[test]
#[should_panic(expected = "Cannot merge two Routes on same path that both have a fallback")]
fn merge_test2() {
    let app3 = Router::new().at("/hello", get(hello).fallback(no_support));
    let app4 = Router::new().at("/hello", post(hi).fallback(no_support));
    app3.merge(app4);
}

#[test]
#[should_panic(expected = "Cannot merge two `Router`s that both have a fallback")]
fn merge_test3() {
    let app1 = Router::new().at("/hello", get(hello)).fallback(notfound);
    let app2 = Router::new().at("/hi", get(hi)).fallback(notfound);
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
fn wrap_middleware_ok() {
    Router::new().at("/", get(hello)).wrap(middleware_api);
}

async fn middleware_api(req: Request, next: Next<'_>) -> Response {
    let mut resp = next.run(req).await;
    resp.headers_mut()
        .insert("mark", HeaderValue::from_static("modified"));
    resp
}

#[test]
fn nest_route_ok() {
    let app1 = Router::new().at("/world", get(hello)).fallback(notfound);
    Router::new().nest("/hello", app1);
}

#[test]
fn handler_forms_ok() {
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
        Middleware, Next, Request, Response, Router, States,
        body::Body,
        get,
        request::{Extensions, Parts},
        response::ResponseFut,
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
    async fn banner(_req: Request, cfg: &Config, visits: &Visits) -> String {
        format!("{} after {} visit(s)", cfg.0, visits.0.get())
    }

    async fn count_visits(req: Request, next: Next<'_>, visits: &Visits) -> Response {
        visits.0.set(visits.0.get() + 1);
        next.run(req).await
    }
    async fn tag(req: Request, next: Next<'_>, cfg: &Config, visits: &Visits) -> Response {
        let mut resp = next.run(req).await;
        let value = format!("{}-{}", cfg.0, visits.0.get());
        resp.headers_mut()
            .insert("x-tag", HeaderValue::from_str(&value).unwrap());
        resp
    }

    struct AuditMw;
    impl Middleware for AuditMw {
        fn transform<'a>(
            &'a self,
            states: &'a States,
            req: Request,
            next: Next<'a>,
        ) -> ResponseFut<'a> {
            Box::pin(async move {
                let audit = states.expect::<Audit>();
                audit.0.set(audit.0.get() + 10);
                next.run(req).await
            })
        }

        fn need(&self, out: &mut Vec<StateMetadata>) {
            out.push(StateMetadata::of::<Audit>());
        }
    }

    fn auth_router() -> Router {
        Router::new().at("/login", get(login)).at("/who", get(who))
    }

    fn request(uri: &str) -> Request {
        Request {
            body: Body::new(Full::new(Bytes::new())),
            parts: Parts {
                method: Method::GET,
                uri: uri.parse().unwrap(),
                version: Version::HTTP_11,
                headers: HeaderMap::new(),
                extensions: Extensions::default(),
                hyper_extensions: Default::default(),
                peer_addr: None,
                tls: false,
            },
        }
    }

    fn all_states() -> States {
        States::new()
            .add(Auth(Cell::new(0)))
            .add(Visits(Cell::new(0)))
            .add(Config("hello"))
            .add(Audit(Cell::new(0)))
    }

    #[test]
    fn states_are_found_by_type() {
        let states = States::new().add(Auth(Cell::new(1))).add(Config("c"));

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
        let _ = States::new().add(Config("a")).add(Config("b"));
    }

    #[test]
    #[should_panic(expected = "no state of type")]
    fn expect_panics_for_a_missing_state() {
        States::new().add(Config("a")).expect::<Visits>();
    }

    #[test]
    fn flat_states_work_through_a_router() {
        let router = Router::new()
            .at("/banner", get(banner))
            .nest("/auth", auth_router())
            .wrap(count_visits)
            .wrap(tag)
            .wrap(AuditMw);
        let states = all_states();
        router.validate(&states).expect("all states are there");

        crate::runtime::block_on(async {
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
            .nest("/b", auth_router());
        router.validate(&all_states()).unwrap();
    }

    #[test]
    fn validate_checks_the_middleware_of_a_route_with_only_a_method_fallback() {
        async fn any_method(_req: Request) -> &'static str {
            "any"
        }

        let router = Router::new()
            .at("/any", crate::router::fallback(any_method))
            .wrap(count_visits);
        let message = router.validate(&States::new()).unwrap_err();
        assert!(message.contains("count_visits"), "{message}");
        assert!(message.contains("Visits"), "{message}");
    }

    #[test]
    fn validate_reports_everything_that_is_missing() {
        async fn fallback(_req: Request, _cfg: &Config) -> &'static str {
            "not found"
        }

        let router = Router::new()
            .at("/banner", get(banner))
            .nest("/auth", auth_router())
            .fallback(fallback)
            .wrap(AuditMw)
            .wrap(count_visits);

        let states = States::new().add(Auth(Cell::new(0)));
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
        assert!(!message.contains("`login` needs"), "{message}");
        assert_eq!(message.matches("AuditMw").count(), 1, "{message}");

        router.validate(&all_states()).unwrap();
    }

    #[test]
    fn the_order_of_the_states_does_not_matter() {
        async fn forward(_req: Request, auth: &Auth, cfg: &Config) -> String {
            format!("{}:{}", auth.0.get(), cfg.0)
        }
        async fn backward(_req: Request, cfg: &Config, auth: &Auth) -> String {
            format!("{}:{}", auth.0.get(), cfg.0)
        }
        async fn mw_forward(req: Request, next: Next<'_>, auth: &Auth, cfg: &Config) -> Response {
            let mut resp = next.run(req).await;
            resp.headers_mut().insert(
                "x-forward",
                HeaderValue::from_str(&format!("{}:{}", auth.0.get(), cfg.0)).unwrap(),
            );
            resp
        }
        async fn mw_backward(req: Request, next: Next<'_>, cfg: &Config, auth: &Auth) -> Response {
            let mut resp = next.run(req).await;
            resp.headers_mut().insert(
                "x-backward",
                HeaderValue::from_str(&format!("{}:{}", auth.0.get(), cfg.0)).unwrap(),
            );
            resp
        }

        let router = Router::new()
            .at("/forward", get(forward))
            .at("/backward", get(backward))
            .wrap(mw_forward)
            .wrap(mw_backward);
        let states = States::new().add(Auth(Cell::new(7))).add(Config("c"));
        router.validate(&states).unwrap();

        crate::runtime::block_on(async {
            for uri in ["/forward", "/backward"] {
                let resp = router.dispatch(&states, request(uri)).await;
                assert_eq!(resp.headers().get("x-forward").unwrap(), "7:c");
                assert_eq!(resp.headers().get("x-backward").unwrap(), "7:c");
                let body = resp.into_body().collect().await.unwrap().to_bytes();
                assert_eq!(body, "7:c".as_bytes());
            }
        });
    }

    macro_rules! numbered_states {
        ($($name:ident),+) => { $(struct $name(u32);)+ };
    }
    #[rustfmt::skip]
    numbered_states!(P1, P2, P3, P4, P5, P6, P7, P8, P9, P10, P11, P12, P13, P14, P15, P16, P17, P18, P19, P20, P21, P22, P23);

    fn numbered_states() -> States {
        States::new()
            .add(P1(1))
            .add(P2(2))
            .add(P3(3))
            .add(P4(4))
            .add(P5(5))
            .add(P6(6))
            .add(P7(7))
            .add(P8(8))
            .add(P9(9))
            .add(P10(10))
            .add(P11(11))
            .add(P12(12))
            .add(P13(13))
            .add(P14(14))
            .add(P15(15))
            .add(P16(16))
            .add(P17(17))
            .add(P18(18))
            .add(P19(19))
            .add(P20(20))
            .add(P21(21))
            .add(P22(22))
            .add(P23(23))
    }

    #[allow(clippy::too_many_arguments)]
    async fn sum_of_all(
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
        p17: &P17,
        p18: &P18,
        p19: &P19,
        p20: &P20,
        p21: &P21,
        p22: &P22,
        p23: &P23,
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
            + p16.0
            + p17.0
            + p18.0
            + p19.0
            + p20.0
            + p21.0
            + p22.0
            + p23.0;
        sum.to_string()
    }

    #[allow(clippy::too_many_arguments)]
    async fn sum_of_all_backwards(
        req: Request,
        next: Next<'_>,
        p23: &P23,
        p22: &P22,
        p21: &P21,
        p20: &P20,
        p19: &P19,
        p18: &P18,
        p17: &P17,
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
            + p16.0
            + p17.0
            + p18.0
            + p19.0
            + p20.0
            + p21.0
            + p22.0
            + p23.0;
        let mut resp = next.run(req).await;
        resp.headers_mut()
            .insert("x-sum", HeaderValue::from_str(&sum.to_string()).unwrap());
        resp
    }

    #[test]
    fn a_handler_and_a_middleware_can_take_23_states() {
        let router = Router::new()
            .at("/sum", get(sum_of_all))
            .wrap(sum_of_all_backwards);
        let states = numbered_states();
        router.validate(&states).unwrap();

        crate::runtime::block_on(async {
            let resp = router.dispatch(&states, request("/sum")).await;
            assert_eq!(resp.headers().get("x-sum").unwrap(), "276");
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(body, "276".as_bytes());
        });
    }

    #[test]
    fn all_23_missing_states_are_reported() {
        let router = Router::new().at("/sum", get(sum_of_all));
        let message = router.validate(&States::new()).unwrap_err();

        for n in 1..=23 {
            assert!(
                message.contains(&format!("P{n}`")),
                "P{n} is missing from:\n{message}"
            );
        }
    }
}

mod path_errors {
    use bytes::Bytes;
    use http::{HeaderMap, Method, StatusCode, Version};
    use http_body_util::Full;
    use serde::Deserialize;

    use crate::{
        IntoResponse, Next, Request, Response, Router, States,
        body::Body,
        get,
        request::{Extensions, Parts},
        types::Path,
    };

    #[derive(Deserialize)]
    struct User {
        id: u32,
    }

    async fn user(req: Request) -> Response {
        match req.path::<User>() {
            Ok(Path(user)) => user.id.to_string().into_response(),
            Err(e) => e.into_response(),
        }
    }

    fn request(uri: &str) -> Request {
        Request {
            body: Body::new(Full::new(Bytes::new())),
            parts: Parts {
                method: Method::GET,
                uri: uri.parse().unwrap(),
                version: Version::HTTP_11,
                headers: HeaderMap::new(),
                extensions: Extensions::default(),
                hyper_extensions: Default::default(),
                peer_addr: None,
                tls: false,
            },
        }
    }

    fn status(router: &Router, uri: &str) -> StatusCode {
        crate::runtime::block_on(router.dispatch(&States::new(), request(uri))).status()
    }

    #[test]
    fn bad_path_values_are_client_errors() {
        let router = Router::new()
            .at("/users/{id}", get(user))
            .at("/raw/{id}", get(user));
        assert_eq!(status(&router, "/users/7"), StatusCode::OK);
        assert_eq!(status(&router, "/users/abc"), StatusCode::BAD_REQUEST);
        assert_eq!(status(&router, "/raw/%FF"), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn path_params_missing_outside_the_router_is_a_server_error() {
        let resp = crate::runtime::block_on(user(request("/users/7")));
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
    /// A middleware that replaces the body, as one that decompresses it would.
    async fn replace_body(req: Request, next: Next<'_>) -> Response {
        let (parts, _body) = req.into_parts();
        next.run(Request::from_parts(parts, Body::empty())).await
    }

    #[test]
    fn path_params_survive_a_request_split_and_joined_again() {
        let router = Router::new()
            .at("/users/{id}", get(user))
            .wrap(replace_body);
        assert_eq!(status(&router, "/users/7"), StatusCode::OK);
    }
}

mod fallbacks {
    use bytes::Bytes;
    use http::{HeaderMap, Method, StatusCode, Version};
    use http_body_util::{BodyExt, Full};

    use crate::{
        Request, Router, States,
        body::Body,
        get,
        request::{Extensions, Parts},
        router::{fallback, post},
    };

    async fn page(_req: Request) -> &'static str {
        "page"
    }

    async fn site_fallback(req: Request) -> String {
        format!("site fallback for {}", req.uri().path())
    }

    async fn api_fallback(req: Request) -> String {
        format!("api fallback for {}", req.uri().path())
    }

    fn request(method: Method, uri: &str) -> Request {
        Request {
            body: Body::new(Full::new(Bytes::new())),
            parts: Parts {
                method,
                uri: uri.parse().unwrap(),
                version: Version::HTTP_11,
                headers: HeaderMap::new(),
                extensions: Extensions::default(),
                hyper_extensions: Default::default(),
                peer_addr: None,
                tls: false,
            },
        }
    }

    fn send(router: &Router, method: Method, uri: &str) -> (StatusCode, String) {
        crate::runtime::block_on(async {
            let resp = router.dispatch(&States::new(), request(method, uri)).await;
            let status = resp.status();
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8(body.to_vec()).unwrap())
        })
    }

    // A gate that answers every request itself, to show which requests a middleware sees.
    async fn teapot(_req: Request, _next: crate::Next<'_>) -> StatusCode {
        StatusCode::IM_A_TEAPOT
    }

    #[test]
    fn an_unhandled_method_runs_through_the_routes_middleware() {
        let router = Router::new().at("/page", get(page)).wrap(teapot);
        assert_eq!(
            send(&router, Method::PUT, "/page").0,
            StatusCode::IM_A_TEAPOT
        );

        let router = Router::new().at("/any", fallback(page)).wrap(teapot);
        assert_eq!(
            send(&router, Method::PUT, "/any").0,
            StatusCode::IM_A_TEAPOT
        );
    }

    #[test]
    fn merged_routes_without_a_fallback_answer_the_405_through_both_sides_middleware() {
        let gated = || Router::new().at("/page", get(page)).wrap(teapot);
        let open = || Router::new().at("/page", post(page));

        for router in [gated().merge(open()), open().merge(gated())] {
            assert_eq!(
                send(&router, Method::GET, "/page").0,
                StatusCode::IM_A_TEAPOT
            );
            assert_eq!(send(&router, Method::POST, "/page").0, StatusCode::OK);
            assert_eq!(
                send(&router, Method::PUT, "/page").0,
                StatusCode::IM_A_TEAPOT
            );
        }

        let router = Router::new()
            .at("/page", get(page))
            .merge(Router::new().at("/page", post(page)));
        assert_eq!(
            send(&router, Method::PUT, "/page").0,
            StatusCode::METHOD_NOT_ALLOWED
        );
    }

    #[test]
    fn a_method_fallback_keeps_its_own_middleware_through_a_merge() {
        let gated = || {
            Router::new()
                .at("/page", get(page).fallback(api_fallback))
                .wrap(teapot)
        };
        let open = || Router::new().at("/page", post(page));
        for router in [gated().merge(open()), open().merge(gated())] {
            assert_eq!(
                send(&router, Method::PUT, "/page").0,
                StatusCode::IM_A_TEAPOT
            );
        }

        // The other side's middleware doesn't follow a fallback that came without it.
        let gated = || Router::new().at("/page", get(page)).wrap(teapot);
        let open = || Router::new().at("/page", post(page).fallback(api_fallback));
        for router in [gated().merge(open()), open().merge(gated())] {
            let (status, body) = send(&router, Method::PUT, "/page");
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, "api fallback for /page");
        }
    }

    #[test]
    fn an_unmatched_path_gets_a_404_without_a_fallback() {
        let router = Router::new().at("/page", get(page));
        assert_eq!(
            send(&router, Method::GET, "/nowhere").0,
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn an_unhandled_method_gets_a_405_without_a_fallback() {
        let router = Router::new().at("/page", get(page)).at("/form", post(page));
        assert_eq!(
            send(&router, Method::DELETE, "/page").0,
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            send(&router, Method::GET, "/form").0,
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(send(&router, Method::HEAD, "/page").0, StatusCode::OK);
    }

    fn allow(router: &Router, method: Method, uri: &str) -> Option<String> {
        crate::runtime::block_on(async {
            let resp = router.dispatch(&States::new(), request(method, uri)).await;
            resp.headers()
                .get(http::header::ALLOW)
                .map(|value| value.to_str().unwrap().to_owned())
        })
    }

    #[test]
    fn a_405_lists_the_allowed_methods() {
        let router = Router::new()
            .at("/page", get(page).delete(page).post(page))
            .at("/form", post(page))
            .at("/both", get(page).head(page));
        assert_eq!(
            allow(&router, Method::PUT, "/page").as_deref(),
            Some("GET, HEAD, POST, DELETE")
        );
        assert_eq!(
            allow(&router, Method::GET, "/form").as_deref(),
            Some("POST")
        );
        assert_eq!(
            allow(&router, Method::PUT, "/both").as_deref(),
            Some("GET, HEAD")
        );
    }

    #[test]
    fn a_route_fallback_handles_every_method_that_the_route_does_not() {
        let router = Router::new()
            .at("/page", get(page).fallback(api_fallback))
            .at("/any", fallback(page));
        assert_eq!(send(&router, Method::PUT, "/page").0, StatusCode::OK);
        assert_eq!(send(&router, Method::PUT, "/any").1, "page");
    }

    fn body(router: &Router, uri: &str) -> String {
        send(router, Method::GET, uri).1
    }

    #[test]
    fn a_real_route_wins_over_the_fallback_in_either_order() {
        let router = Router::new()
            .fallback(site_fallback)
            .at("/", get(page))
            .at("/{id}", get(page));
        assert_eq!(body(&router, "/"), "page");
        assert_eq!(body(&router, "/7"), "page");
        assert_eq!(body(&router, "/7/deep"), "site fallback for /7/deep");
        assert_eq!(
            send(&router, Method::POST, "/").0,
            StatusCode::METHOD_NOT_ALLOWED
        );
    }

    #[test]
    #[should_panic(expected = "A `Router` can have only one fallback")]
    fn a_router_can_have_only_one_fallback() {
        Router::new().fallback(api_fallback).fallback(site_fallback);
    }

    #[test]
    fn a_nested_fallback_handles_unmatched_paths_under_its_prefix() {
        let api = Router::new().at("/users", get(page)).fallback(api_fallback);
        let router = Router::new()
            .at("/", get(page))
            .nest("/api", api)
            .fallback(site_fallback);

        assert_eq!(body(&router, "/api/users"), "page");
        assert_eq!(body(&router, "/api/nope"), "api fallback for /api/nope");
        assert_eq!(body(&router, "/api"), "api fallback for /api");
        assert_eq!(body(&router, "/api/"), "api fallback for /api/");
        assert_eq!(body(&router, "/apix"), "site fallback for /apix");
        assert_eq!(body(&router, "/nope"), "site fallback for /nope");
    }

    #[test]
    fn a_nested_fallback_covers_both_forms_of_a_prefix_with_a_slash() {
        let api = Router::new().at("/", get(page)).fallback(api_fallback);
        let router = Router::new().nest("/api/", api).fallback(site_fallback);

        assert_eq!(body(&router, "/api/"), "page");
        assert_eq!(body(&router, "/api"), "api fallback for /api");
        assert_eq!(body(&router, "/api/nope"), "api fallback for /api/nope");
    }

    #[test]
    fn a_real_route_at_either_form_of_the_prefix_wins_over_the_nested_fallback() {
        let api = Router::new().at("/", get(page)).fallback(api_fallback);
        let router = Router::new().nest("/api", api);

        assert_eq!(body(&router, "/api"), "page");
        assert_eq!(body(&router, "/api/"), "api fallback for /api/");

        let api = Router::new().fallback(api_fallback);
        let router = Router::new().at("/api/", get(page)).nest("/api", api);
        assert_eq!(body(&router, "/api/"), "page");
        assert_eq!(body(&router, "/api"), "api fallback for /api");
    }

    #[test]
    fn a_nested_router_without_a_fallback_uses_the_outer_one() {
        let api = Router::new().at("/users", get(page));
        let router = Router::new().nest("/api", api).fallback(site_fallback);
        assert_eq!(body(&router, "/api/nope"), "site fallback for /api/nope");
    }

    #[test]
    fn the_most_specific_nested_fallback_wins() {
        let v1 = Router::new().fallback(site_fallback);
        let api = Router::new().nest("/v1", v1).fallback(api_fallback);
        let router = Router::new().nest("/api", api);

        assert_eq!(body(&router, "/api/v1/x"), "site fallback for /api/v1/x");
        assert_eq!(body(&router, "/api/v2/x"), "api fallback for /api/v2/x");
        assert_eq!(
            send(&router, Method::GET, "/other").0,
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn a_nested_fallback_next_to_a_param_route_covers_only_the_prefix() {
        let users = Router::new().at("/{id}", get(page)).fallback(api_fallback);
        let router = Router::new().nest("/users", users).fallback(site_fallback);

        assert_eq!(body(&router, "/users/7"), "page");
        assert_eq!(body(&router, "/users"), "api fallback for /users");
        assert_eq!(body(&router, "/users/"), "api fallback for /users/");
        assert_eq!(
            body(&router, "/users/7/deep"),
            "site fallback for /users/7/deep"
        );
    }

    #[test]
    fn merge_keeps_nested_fallbacks() {
        let module = Router::new().nest("/api", Router::new().fallback(api_fallback));
        let router = Router::new().at("/", get(page)).merge(module);
        assert_eq!(body(&router, "/api/nope"), "api fallback for /api/nope");
    }

    #[test]
    #[should_panic(expected = "Cannot merge two Routers that both have fallbacks")]
    fn two_nested_fallbacks_at_one_prefix_panic() {
        Router::new()
            .nest("/api", Router::new().fallback(api_fallback))
            .nest("/api", Router::new().fallback(site_fallback));
    }

    #[test]
    fn validate_checks_nested_fallbacks() {
        struct Missing;
        async fn needs_state(_req: Request, _m: &Missing) -> &'static str {
            "never"
        }
        let router = Router::new().nest("/api", Router::new().fallback(needs_state));
        let message = router.validate(&States::new()).unwrap_err();
        assert!(message.contains("Missing"), "{message}");
    }
}

mod rejections {
    use std::convert::Infallible;

    use bytes::Bytes;
    use http::{HeaderMap, HeaderValue, Method, StatusCode, Version, header::CONTENT_TYPE};
    use http_body::Frame;
    use http_body_util::{BodyExt, Full, StreamBody};
    use serde::Deserialize;

    use crate::{
        BodyLimit, Form, IntoResponse, Json, JsonError, Path, Rejection, Request, Router, States,
        body::Body,
        get, post,
        request::{Extensions, Parts},
        response::Result,
    };

    #[derive(Deserialize)]
    struct Signup {
        age: u8,
    }

    async fn json(req: Request) -> Result<String> {
        let Json(Signup { age }) = req.into_json().await?;
        Ok(age.to_string())
    }

    async fn form(req: Request) -> Result<String> {
        let Form(Signup { age }) = req.into_form().await?;
        Ok(age.to_string())
    }

    async fn bytes(req: Request) -> Result<String> {
        Ok(req.into_bytes().await?.len().to_string())
    }

    fn request(
        method: Method,
        uri: &str,
        content_type: Option<&'static str>,
        body: Body,
    ) -> Request {
        let mut headers = HeaderMap::new();
        if let Some(content_type) = content_type {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        Request {
            body,
            parts: Parts {
                method,
                uri: uri.parse().unwrap(),
                version: Version::HTTP_11,
                headers,
                extensions: Extensions::default(),
                hyper_extensions: Default::default(),
                peer_addr: None,
                tls: false,
            },
        }
    }

    fn post_body(uri: &str, content_type: &'static str, body: impl Into<Bytes>) -> Request {
        let body = Body::new(Full::new(body.into()));
        request(Method::POST, uri, Some(content_type), body)
    }

    fn send(router: &Router, req: Request) -> (StatusCode, Option<HeaderValue>, String) {
        crate::runtime::block_on(async {
            let resp = router.dispatch(&States::new(), req).await;
            let status = resp.status();
            let content_type = resp.headers().get(CONTENT_TYPE).cloned();
            let body = resp.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                content_type,
                String::from_utf8(body.to_vec()).unwrap(),
            )
        })
    }

    fn status(router: &Router, req: Request) -> StatusCode {
        send(router, req).0
    }

    #[test]
    fn a_body_that_fails_to_deserialize_gets_a_422_as_json_or_as_a_form() {
        let router = Router::new()
            .at("/json", post(json))
            .at("/form", post(form));
        let json = post_body("/json", "application/json", r#"{"age":"old"}"#);
        let form = post_body("/form", "application/x-www-form-urlencoded", "age=old");
        assert_eq!(status(&router, json), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(status(&router, form), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn json_that_does_not_parse_gets_a_400() {
        let router = Router::new().at("/json", post(json));
        for body in [r#"{"age":"#, r#"{age: 3}"#, r#"{"age":3} trailing"#] {
            let req = post_body("/json", "application/json", body);
            assert_eq!(status(&router, req), StatusCode::BAD_REQUEST, "{body}");
        }
    }

    #[test]
    fn a_form_in_the_query_string_that_fails_to_deserialize_gets_a_400() {
        let router = Router::new().at("/form", get(form));
        let req = request(Method::GET, "/form?age=old", None, Body::empty());
        assert_eq!(status(&router, req), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn a_rejection_is_plain_text() {
        let router = Router::new().at("/json", post(json));
        let req = post_body("/json", "text/plain", "{}");
        let (status, content_type, body) = send(&router, req);
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(content_type.unwrap(), "text/plain; charset=utf-8");
        assert_eq!(
            body,
            "Expected a request with `Content-Type: application/json`"
        );
    }

    #[test]
    fn a_body_over_the_default_limit_gets_a_413() {
        let router = Router::new().at("/bytes", post(bytes));
        let at_limit = post_body("/bytes", "application/octet-stream", vec![0; 2 << 20]);
        let over_limit = post_body("/bytes", "application/octet-stream", vec![0; (2 << 20) + 1]);
        assert_eq!(send(&router, at_limit).2, (2 << 20).to_string());
        assert_eq!(status(&router, over_limit), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn a_body_without_a_length_is_cut_off_at_the_limit() {
        let router = Router::new().at("/bytes", post(bytes)).wrap(BodyLimit(10));
        let chunks = (0..3).map(|_| Ok::<_, Infallible>(Frame::data(Bytes::from_static(b"1234"))));
        let body = Body::new(StreamBody::new(futures::stream::iter(chunks)));
        let req = request(Method::POST, "/bytes", None, body);
        assert_eq!(status(&router, req), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn body_limit_changes_the_limit_for_the_routes_it_wraps() {
        let router = Router::new()
            .at("/bytes", post(bytes))
            .nest(
                "/big",
                Router::new()
                    .at("/bytes", post(bytes))
                    .wrap(BodyLimit(4 << 20)),
            )
            .nest(
                "/small",
                Router::new().at("/bytes", post(bytes)).wrap(BodyLimit(4)),
            );
        let body = || vec![0; 3 << 20];
        let big = post_body("/big/bytes", "application/octet-stream", body());
        let default = post_body("/bytes", "application/octet-stream", body());
        let small = post_body("/small/bytes", "application/octet-stream", "12345");
        assert_eq!(status(&router, big), StatusCode::OK);
        assert_eq!(status(&router, default), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(status(&router, small), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn extracting_path_parameters_on_a_route_without_any_is_a_server_error() {
        #[derive(Deserialize)]
        struct Id {
            id: u32,
        }
        async fn user(req: Request) -> Result<String> {
            let Path(Id { id }) = req.path()?;
            Ok(id.to_string())
        }

        let router = Router::new().at("/user", get(user));
        let req = request(Method::GET, "/user", None, Body::empty());
        assert_eq!(status(&router, req), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn a_handler_can_mix_monet_errors_status_codes_and_its_own_errors() {
        struct NotFound;
        impl IntoResponse for NotFound {
            fn into_response(self) -> crate::Response {
                StatusCode::NOT_FOUND.into_response()
            }
        }
        #[derive(Deserialize)]
        struct Who {
            user: String,
        }
        fn find_balance(user: &str) -> std::result::Result<&'static str, NotFound> {
            match user {
                "alice" => Ok("42"),
                "bob" => Ok("0"),
                _ => Err(NotFound),
            }
        }
        async fn balance(req: Request) -> Result<&'static str> {
            let Json(Who { user }) = req.into_json().await?;
            let balance = find_balance(&user)?;
            if balance == "0" {
                return Err(StatusCode::PAYMENT_REQUIRED.into());
            }
            Ok(balance)
        }

        let router = Router::new().at("/balance", post(balance));
        let ask = |body: &'static str| post_body("/balance", "application/json", body);
        assert_eq!(send(&router, ask(r#"{"user":"alice"}"#)).2, "42");
        assert_eq!(
            status(&router, ask(r#"{"user":"bob"}"#)),
            StatusCode::PAYMENT_REQUIRED
        );
        assert_eq!(
            status(&router, ask(r#"{"user":"carol"}"#)),
            StatusCode::NOT_FOUND
        );
        let not_json = post_body("/balance", "text/plain", "{}");
        assert_eq!(
            status(&router, not_json),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
    }

    #[test]
    fn an_app_can_build_its_own_error_response_from_the_status_and_the_message() {
        struct ApiError(StatusCode, String);

        impl<E: Rejection> From<E> for ApiError {
            fn from(err: E) -> Self {
                Self(err.status(), err.to_string())
            }
        }

        impl IntoResponse for ApiError {
            fn into_response(self) -> crate::Response {
                (self.0, format!("error: {}", self.1)).into_response()
            }
        }

        async fn api(req: Request) -> std::result::Result<&'static str, ApiError> {
            let Json(_) = req.into_json::<Signup>().await?;
            Ok("ok")
        }

        let router = Router::new().at("/api", post(api));
        let req = post_body("/api", "application/json", r#"{"age":"old"}"#);
        let (status, _, body) = send(&router, req);
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            body.starts_with("error: Failed to deserialize the JSON body"),
            "{body}"
        );
    }

    #[test]
    fn a_handler_can_match_the_errors_of_one_method() {
        async fn lenient(req: Request) -> crate::Response {
            match req.into_json::<Signup>().await {
                Ok(_) => "ok".into_response(),
                Err(JsonError::MissingContentType) => "please send JSON".into_response(),
                Err(err) => err.into_response(),
            }
        }

        let router = Router::new().at("/lenient", post(lenient));
        let req = post_body("/lenient", "text/plain", "{}");
        assert_eq!(send(&router, req).2, "please send JSON");
    }
}
