use http::StatusCode;
use monet::test_util::{TestRequest, text};

fn send(req: TestRequest<'_>) -> (StatusCode, String) {
    monet::block_on(async {
        let resp = req.await;
        (resp.status(), text(resp).await)
    })
}

mod basic {
    use http::{HeaderValue, StatusCode};
    use monet::{
        Next, Request, Response, Router,
        router::{get, post},
    };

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
        let app3 = Router::new().at("/hello", get(hello).any(no_support));
        let app4 = Router::new().at("/hello", post(hi).any(no_support));
        app3.merge(app4);
    }

    #[test]
    #[should_panic(expected = "Cannot merge two `Router`s that both have a fallback")]
    fn merge_test3() {
        let app1 = Router::new().at("/hello", get(hello)).fallback(notfound);
        let app2 = Router::new().at("/hi", get(hi)).fallback(notfound);
        app1.merge(app2);
    }

    #[test]
    #[should_panic(expected = "Invalid path `/users/{uuid}`: conflicts with `/users/{id}`")]
    fn two_paths_that_match_the_same_uri_panic() {
        Router::new()
            .at("/users/{id}", get(hello))
            .at("/users/{uuid}", get(hi));
    }

    #[test]
    #[should_panic(expected = "Invalid path `/{*rest}/edit`: Catch-all parameters are only")]
    fn a_path_with_invalid_syntax_panics() {
        Router::new().at("/{*rest}/edit", get(hello));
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
}

mod state {
    use std::cell::Cell;

    use http::HeaderValue;
    use monet::{
        Middleware, Next, Request, Response, Router, ServeDir, State, StateType,
        router::{any, get},
        test_util::{TestClient, text, validate},
    };

    #[test]
    fn handler_with_states() {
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
        async fn transform(&self, req: Request, next: Next<'_>) -> Response {
            assert!(next.state::<State>().contains::<Audit>(), "the whole state");
            let audit: &Audit = next.state();
            let resp = next.run(req).await;
            audit.0.set(audit.0.get() + 10);
            resp
        }

        fn required_state(&self) -> Vec<StateType> {
            vec![StateType::of::<Audit>()]
        }
    }

    fn auth_router() -> Router {
        Router::new().at("/login", get(login)).at("/who", get(who))
    }

    fn all_states() -> State {
        State::new()
            .add(Auth(Cell::new(0)))
            .add(Visits(Cell::new(0)))
            .add(Config("hello"))
            .add(Audit(Cell::new(0)))
    }

    #[test]
    fn states_are_found_by_type() {
        let state = State::new().add(Auth(Cell::new(1))).add(Config("c"));

        assert_eq!(state.len(), 2);
        assert!(state.contains::<Auth>() && state.contains::<Config>());
        assert!(!state.contains::<Visits>());
        assert_eq!(state.expect::<Auth>().0.get(), 1);
        assert_eq!(state.expect::<Config>().0, "c");
        assert!(state.get::<Visits>().is_none());
    }

    #[test]
    fn a_handler_and_a_middleware_can_take_the_whole_state() {
        async fn count(req: Request, next: Next<'_>, state: &State) -> Response {
            let visits = state.expect::<Visits>();
            visits.0.set(visits.0.get() + 1);
            next.run(req).await
        }
        async fn show(_req: Request, state: &State, cfg: &Config) -> String {
            format!("{} {}", cfg.0, state.expect::<Visits>().0.get())
        }

        let router = Router::new().at("/", get(show)).wrap(count);
        let state = State::new().add(Config("visits")).add(Visits(Cell::new(0)));
        let client = TestClient::new((router, state));
        monet::block_on(async {
            assert_eq!(text(client.get("/").await).await, "visits 1");
        });
    }

    #[test]
    #[should_panic(expected = "was added twice")]
    fn the_same_state_type_can_not_be_added_twice() {
        let _ = State::new().add(Config("a")).add(Config("b"));
    }

    #[test]
    #[should_panic(expected = "no state of type")]
    fn expect_panics_for_a_missing_state() {
        State::new().add(Config("a")).expect::<Visits>();
    }

    #[test]
    fn flat_states_work_through_a_router() {
        let router = Router::new()
            .at("/banner", get(banner))
            .nest("/auth", auth_router())
            .wrap(count_visits)
            .wrap(tag)
            .wrap(AuditMw);
        let client = TestClient::new((router, all_states()));

        monet::block_on(async {
            let mut seen = Vec::new();
            for uri in ["/banner", "/auth/login", "/auth/login", "/auth/who"] {
                let resp = client.get(uri).await;
                let tag = resp
                    .headers()
                    .get("x-tag")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                seen.push((text(resp).await, tag));
            }

            assert_eq!(
                seen[0],
                ("hello after 1 visit(s)".to_string(), "hello-1".to_string())
            );
            assert_eq!(seen[1], ("login #1".to_string(), "hello-2".to_string()));
            assert_eq!(seen[2], ("login #2".to_string(), "hello-3".to_string()));
            assert_eq!(seen[3], ("2 login(s)".to_string(), "hello-4".to_string()));
            assert_eq!(client.state().expect::<Audit>().0.get(), 40);
        });
    }

    #[test]
    fn modules_can_be_merged_and_nested_without_any_state_type() {
        let router = Router::new()
            .merge(Router::new().at("/banner", get(banner)))
            .nest("/a", auth_router())
            .nest("/b", auth_router());
        validate(&router, &all_states()).unwrap();
    }

    #[test]
    fn validate_checks_the_middleware_of_a_route_with_only_a_method_fallback() {
        async fn any_method(_req: Request) -> &'static str {
            "any"
        }

        let router = Router::new().at("/any", any(any_method)).wrap(count_visits);
        let message = validate(&router, &State::new()).unwrap_err();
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

        let state = State::new().add(Auth(Cell::new(0)));
        let message = validate(&router, &state).unwrap_err();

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

        validate(&router, &all_states()).unwrap();
    }

    #[test]
    fn validate_checks_the_fallback_of_a_serve_dir() {
        async fn not_found(_req: Request, _cfg: &Config) -> &'static str {
            "not found"
        }

        let router =
            Router::new().serve_dir("/static", ServeDir::new("static").fallback(not_found));
        let message = validate(&router, &State::new()).unwrap_err();
        assert!(message.contains("Config"), "{message}");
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
        let state = State::new().add(Auth(Cell::new(7))).add(Config("c"));
        let client = TestClient::new((router, state));

        monet::block_on(async {
            for uri in ["/forward", "/backward"] {
                let resp = client.get(uri).await;
                assert_eq!(resp.headers().get("x-forward").unwrap(), "7:c");
                assert_eq!(resp.headers().get("x-backward").unwrap(), "7:c");
                assert_eq!(text(resp).await, "7:c");
            }
        });
    }

    macro_rules! numbered_states {
    ($($name:ident),+) => { $(struct $name(u32);)+ };
}
    #[rustfmt::skip]
numbered_states!(P1, P2, P3, P4, P5, P6, P7, P8, P9, P10, P11, P12);

    fn numbered_states() -> State {
        State::new()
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
    ) -> String {
        let sum =
            p1.0 + p2.0 + p3.0 + p4.0 + p5.0 + p6.0 + p7.0 + p8.0 + p9.0 + p10.0 + p11.0 + p12.0;
        sum.to_string()
    }

    #[allow(clippy::too_many_arguments)]
    async fn sum_of_all_backwards(
        req: Request,
        next: Next<'_>,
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
        let sum =
            p1.0 + p2.0 + p3.0 + p4.0 + p5.0 + p6.0 + p7.0 + p8.0 + p9.0 + p10.0 + p11.0 + p12.0;
        let mut resp = next.run(req).await;
        resp.headers_mut()
            .insert("x-sum", HeaderValue::from_str(&sum.to_string()).unwrap());
        resp
    }

    #[test]
    fn all_12_missing_states_are_reported() {
        let router = Router::new().at("/sum", get(sum_of_all));
        let message = monet::test_util::validate(&router, &State::new()).unwrap_err();

        for n in 1..=12 {
            assert!(
                message.contains(&format!("P{n}`")),
                "P{n} is missing from:\n{message}"
            );
        }
    }

    #[test]
    fn a_handler_and_a_middleware_can_take_12_states() {
        let router = Router::new()
            .at("/sum", get(sum_of_all))
            .wrap(sum_of_all_backwards);
        let client = TestClient::new((router, numbered_states()));

        monet::block_on(async {
            let resp = client.get("/sum").await;
            assert_eq!(resp.headers().get("x-sum").unwrap(), "78");
            assert_eq!(text(resp).await, "78");
        });
    }
}

mod path_errors {
    use http::StatusCode;
    use monet::{
        Body, IntoResponse, Next, Path, Request, Response, Router, ServeDir,
        router::{any, get},
        test_util::TestClient,
    };
    use serde::Deserialize;

    use super::send;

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

    fn status(client: &TestClient, uri: &str) -> StatusCode {
        monet::block_on(client.get(uri)).status()
    }

    #[test]
    fn bad_path_values_are_client_errors() {
        let client = TestClient::new(
            Router::new()
                .at("/users/{id}", get(user))
                .at("/raw/{id}", get(user)),
        );
        assert_eq!(status(&client, "/users/7"), StatusCode::OK);
        assert_eq!(status(&client, "/users/abc"), StatusCode::BAD_REQUEST);
        assert_eq!(status(&client, "/raw/%FF"), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn path_params_missing_outside_the_router_is_a_server_error() {
        let req = http::Request::get("/users/7").body(Body::empty()).unwrap();
        let resp = monet::block_on(user(req.into()));
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
    async fn replace_body(req: Request, next: Next<'_>) -> Response {
        let (parts, _body) = req.into_parts();
        next.run(Request::from_parts(parts, Body::empty())).await
    }

    #[test]
    fn path_params_survive_a_request_split_and_joined_again() {
        let client = TestClient::new(
            Router::new()
                .at("/users/{id}", get(user))
                .wrap(replace_body),
        );
        assert_eq!(status(&client, "/users/7"), StatusCode::OK);
    }

    #[test]
    fn extract_matched_path_from_request() {
        let client = TestClient::new(Router::new().at(
            "/{a}",
            get(|req: Request| async move { req.matched_path().unwrap().to_string() }),
        ));

        let resp = send(client.get("/matchme"));
        assert_eq!(resp.1, "/{a}");
    }

    #[test]
    fn shall_ok_to_extract_matched_path_from_inner_nested_router() {
        let client = TestClient::new(Router::new().nest(
            "/{a}",
            Router::new().at(
                "/{b}",
                get(|req: Request| async move { req.matched_path().unwrap().to_string() }),
            ),
        ));

        let resp = send(client.get("/foo/bar"));
        assert_eq!(resp.1, "/{a}/{b}");
    }

    #[test]
    fn a_nested_fallback_has_no_matched_path() {
        let client = TestClient::new(
            Router::new().nest(
                "/{a}",
                Router::new()
                    .fallback(|req: Request| async move { format!("{:?}", req.matched_path()) }),
            ),
        );
        for uri in ["/foo", "/foo/", "/foo/bar"] {
            assert_eq!(send(client.get(uri)).1, "None");
        }
    }

    #[test]
    fn a_file_from_serve_dir_has_no_matched_path() {
        async fn matched_path(req: Request, _next: Next<'_>) -> String {
            format!("{:?}", req.matched_path())
        }
        let client = TestClient::new(
            Router::new()
                .serve_dir("/static", ServeDir::new("tests/data"))
                .wrap(matched_path),
        );
        assert_eq!(send(client.get("/static/index.html")).1, "None");
    }

    #[test]
    fn an_any_route_has_its_matched_path() {
        let client = TestClient::new(Router::new().nest(
            "/{a}",
            Router::new().at(
                "/{b}",
                any(|req: Request| async move { req.matched_path().unwrap().to_string() }),
            ),
        ));
        assert_eq!(send(client.get("/foo/bar")).1, "/{a}/{b}");
    }
}

mod fallbacks {
    use http::StatusCode;
    use monet::{
        Request, Router,
        router::{any, get, post},
        test_util::{TestClient, TestRequest},
    };

    use super::send;

    async fn page(_req: Request) -> &'static str {
        "page"
    }

    async fn site_fallback(req: Request) -> String {
        format!("site fallback for {}", req.uri().path())
    }

    async fn api_fallback(req: Request) -> String {
        format!("api fallback for {}", req.uri().path())
    }

    async fn teapot(_req: Request, _next: monet::Next<'_>) -> StatusCode {
        StatusCode::IM_A_TEAPOT
    }

    #[test]
    fn an_unhandled_method_runs_through_the_routes_middleware() {
        let client = TestClient::new(Router::new().at("/page", get(page)).wrap(teapot));
        assert_eq!(send(client.put("/page")).0, StatusCode::IM_A_TEAPOT);

        let client = TestClient::new(Router::new().at("/any", any(page)).wrap(teapot));
        assert_eq!(send(client.put("/any")).0, StatusCode::IM_A_TEAPOT);
    }

    #[test]
    fn route_wrap_covers_only_the_handlers_added_before_it() {
        let client = TestClient::new(
            Router::new()
                .at("/page", post(page).wrap(teapot).get(page))
                .at("/any", get(page).wrap(teapot).any(page))
                .at("/open", get(page)),
        );
        assert_eq!(send(client.post("/page")).0, StatusCode::IM_A_TEAPOT);
        assert_eq!(send(client.get("/page")).0, StatusCode::OK);
        assert_eq!(send(client.put("/page")).0, StatusCode::IM_A_TEAPOT);
        assert_eq!(send(client.get("/any")).0, StatusCode::IM_A_TEAPOT);
        assert_eq!(send(client.put("/any")).0, StatusCode::OK);
        assert_eq!(send(client.get("/open")).0, StatusCode::OK);
        assert_eq!(send(client.get("/nowhere")).0, StatusCode::NOT_FOUND);
    }

    #[test]
    fn merged_routes_without_a_fallback_answer_the_405_through_both_sides_middleware() {
        let gated = || Router::new().at("/page", get(page)).wrap(teapot);
        let open = || Router::new().at("/page", post(page));

        for client in [gated().merge(open()), open().merge(gated())].map(TestClient::new) {
            assert_eq!(send(client.get("/page")).0, StatusCode::IM_A_TEAPOT);
            assert_eq!(send(client.post("/page")).0, StatusCode::OK);
            assert_eq!(send(client.put("/page")).0, StatusCode::IM_A_TEAPOT);
        }

        let client = TestClient::new(
            Router::new()
                .at("/page", get(page))
                .merge(Router::new().at("/page", post(page))),
        );
        assert_eq!(send(client.put("/page")).0, StatusCode::METHOD_NOT_ALLOWED);
    }

    #[test]
    fn a_method_fallback_keeps_its_own_middleware_through_a_merge() {
        let gated = || {
            Router::new()
                .at("/page", get(page).any(api_fallback))
                .wrap(teapot)
        };
        let open = || Router::new().at("/page", post(page));
        for client in [gated().merge(open()), open().merge(gated())].map(TestClient::new) {
            assert_eq!(send(client.put("/page")).0, StatusCode::IM_A_TEAPOT);
        }

        let gated = || Router::new().at("/page", get(page)).wrap(teapot);
        let open = || Router::new().at("/page", post(page).any(api_fallback));
        for client in [gated().merge(open()), open().merge(gated())].map(TestClient::new) {
            let (status, body) = send(client.put("/page"));
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, "api fallback for /page");
        }
    }

    #[test]
    fn an_unmatched_path_gets_a_404_without_a_fallback() {
        let client = TestClient::new(Router::new().at("/page", get(page)));
        assert_eq!(send(client.get("/nowhere")).0, StatusCode::NOT_FOUND);
    }

    #[test]
    fn an_unhandled_method_gets_a_405_without_a_fallback() {
        let client = TestClient::new(Router::new().at("/page", get(page)).at("/form", post(page)));
        assert_eq!(
            send(client.delete("/page")).0,
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(send(client.get("/form")).0, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(send(client.head("/page")).0, StatusCode::OK);
    }

    fn allow(req: TestRequest<'_>) -> Option<String> {
        let resp = monet::block_on(req);
        resp.headers()
            .get(http::header::ALLOW)
            .map(|value| value.to_str().unwrap().to_owned())
    }

    #[test]
    fn a_query_request_reaches_its_handler_with_the_body() {
        async fn search(req: Request) -> String {
            format!(
                "search {}",
                String::from_utf8_lossy(&req.into_bytes().await.unwrap())
            )
        }

        let client = TestClient::new(Router::new().at("/search", get(page).query(search)));
        let (status, body) = send(
            client
                .request(http::Method::QUERY, "/search")
                .body("q=monet"),
        );
        assert_eq!((status, body.as_str()), (StatusCode::OK, "search q=monet"));
        assert_eq!(
            allow(client.post("/search")).as_deref(),
            Some("GET, HEAD, QUERY")
        );
    }

    #[test]
    fn a_405_lists_the_allowed_methods() {
        let client = TestClient::new(
            Router::new()
                .at("/page", get(page).delete(page).post(page))
                .at("/form", post(page))
                .at("/both", get(page).head(page)),
        );
        assert_eq!(
            allow(client.put("/page")).as_deref(),
            Some("GET, HEAD, POST, DELETE")
        );
        assert_eq!(allow(client.get("/form")).as_deref(), Some("POST"));
        assert_eq!(allow(client.put("/both")).as_deref(), Some("GET, HEAD"));
    }

    #[test]
    fn a_route_fallback_handles_every_method_that_the_route_does_not() {
        let client = TestClient::new(
            Router::new()
                .at("/page", get(page).any(api_fallback))
                .at("/any", any(page)),
        );
        assert_eq!(send(client.put("/page")).0, StatusCode::OK);
        assert_eq!(send(client.put("/any")).1, "page");
    }

    fn body(client: &TestClient, uri: &str) -> String {
        send(client.get(uri)).1
    }

    #[test]
    fn a_real_route_wins_over_the_fallback_in_either_order() {
        let client = TestClient::new(
            Router::new()
                .fallback(site_fallback)
                .at("/", get(page))
                .at("/{id}", get(page)),
        );
        assert_eq!(body(&client, "/"), "page");
        assert_eq!(body(&client, "/7"), "page");
        assert_eq!(body(&client, "/7/deep"), "site fallback for /7/deep");
        assert_eq!(send(client.post("/")).0, StatusCode::METHOD_NOT_ALLOWED);
    }

    #[test]
    #[should_panic(expected = "A `Router` can have only one fallback")]
    fn a_router_can_have_only_one_fallback() {
        Router::new().fallback(api_fallback).fallback(site_fallback);
    }

    #[test]
    fn a_nested_fallback_handles_unmatched_paths_under_its_prefix() {
        let api = Router::new().at("/users", get(page)).fallback(api_fallback);
        let client = TestClient::new(
            Router::new()
                .at("/", get(page))
                .nest("/api", api)
                .fallback(site_fallback),
        );

        assert_eq!(body(&client, "/api/users"), "page");
        assert_eq!(body(&client, "/api/nope"), "api fallback for /api/nope");
        assert_eq!(body(&client, "/api"), "api fallback for /api");
        assert_eq!(body(&client, "/api/"), "api fallback for /api/");
        assert_eq!(body(&client, "/apix"), "site fallback for /apix");
        assert_eq!(body(&client, "/nope"), "site fallback for /nope");
    }

    #[test]
    fn a_nested_fallback_covers_both_forms_of_a_prefix_with_a_slash() {
        let api = Router::new().at("/", get(page)).fallback(api_fallback);
        let client = TestClient::new(Router::new().nest("/api/", api).fallback(site_fallback));

        assert_eq!(body(&client, "/api/"), "page");
        assert_eq!(body(&client, "/api"), "api fallback for /api");
        assert_eq!(body(&client, "/api/nope"), "api fallback for /api/nope");
    }

    #[test]
    fn a_real_route_at_either_form_of_the_prefix_wins_over_the_nested_fallback() {
        let api = Router::new().at("/", get(page)).fallback(api_fallback);
        let client = TestClient::new(Router::new().nest("/api", api));

        assert_eq!(body(&client, "/api"), "page");
        assert_eq!(body(&client, "/api/"), "api fallback for /api/");

        let api = Router::new().fallback(api_fallback);
        let client = TestClient::new(Router::new().at("/api/", get(page)).nest("/api", api));
        assert_eq!(body(&client, "/api/"), "page");
        assert_eq!(body(&client, "/api"), "api fallback for /api");
    }

    #[test]
    fn a_nested_router_without_a_fallback_uses_the_outer_one() {
        let api = Router::new().at("/users", get(page));
        let client = TestClient::new(Router::new().nest("/api", api).fallback(site_fallback));
        assert_eq!(body(&client, "/api/nope"), "site fallback for /api/nope");
    }

    #[test]
    fn the_most_specific_nested_fallback_wins() {
        let v1 = Router::new().fallback(site_fallback);
        let api = Router::new().nest("/v1", v1).fallback(api_fallback);
        let client = TestClient::new(Router::new().nest("/api", api));

        assert_eq!(body(&client, "/api/v1/x"), "site fallback for /api/v1/x");
        assert_eq!(body(&client, "/api/v2/x"), "api fallback for /api/v2/x");
        assert_eq!(send(client.get("/other")).0, StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_nested_fallback_next_to_a_param_route_covers_only_the_prefix() {
        let users = Router::new().at("/{id}", get(page)).fallback(api_fallback);
        let client = TestClient::new(Router::new().nest("/users", users).fallback(site_fallback));

        assert_eq!(body(&client, "/users/7"), "page");
        assert_eq!(body(&client, "/users"), "api fallback for /users");
        assert_eq!(body(&client, "/users/"), "api fallback for /users/");
        assert_eq!(
            body(&client, "/users/7/deep"),
            "site fallback for /users/7/deep"
        );
    }

    #[test]
    fn a_nested_fallback_does_not_replace_an_earlier_param_route() {
        let client = TestClient::new(
            Router::new()
                .at("/users/{id}", get(page))
                .nest("/users", Router::new().fallback(api_fallback))
                .fallback(site_fallback),
        );

        assert_eq!(body(&client, "/users/7"), "page");
        assert_eq!(body(&client, "/users"), "api fallback for /users");
        assert_eq!(
            body(&client, "/users/7/deep"),
            "site fallback for /users/7/deep"
        );
    }

    #[test]
    #[should_panic(expected = "Invalid path `/api/{id}.json`: `Insertion failed due to conflict")]
    fn a_route_that_replaces_a_nested_fallback_can_still_conflict_with_another_route() {
        Router::new()
            .at("/api/x{name}", get(page))
            .nest("/api", Router::new().fallback(api_fallback))
            .at("/api/{id}.json", get(page));
    }

    #[test]
    fn merge_keeps_nested_fallbacks() {
        let module = Router::new().nest("/api", Router::new().fallback(api_fallback));
        let client = TestClient::new(Router::new().at("/", get(page)).merge(module));
        assert_eq!(body(&client, "/api/nope"), "api fallback for /api/nope");
    }

    #[test]
    fn a_nested_fallback_runs_through_the_middleware_that_wraps_it() {
        let client = TestClient::new(
            Router::new()
                .nest("/api", Router::new().fallback(api_fallback))
                .wrap(teapot)
                .at("/api/", get(page)),
        );
        for uri in ["/api", "/api/nope"] {
            assert_eq!(send(client.get(uri)).0, StatusCode::IM_A_TEAPOT);
        }
        assert_eq!(body(&client, "/api/"), "page");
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
        let message = monet::test_util::validate(&router, &monet::State::new()).unwrap_err();
        assert!(message.contains("Missing"), "{message}");
    }

    async fn tag(req: Request, next: monet::Next<'_>) -> monet::Response {
        let mut resp = next.run(req).await;
        resp.headers_mut()
            .insert("x-tag", http::HeaderValue::from_static("tagged"));
        resp
    }

    fn tagged(client: &TestClient, uri: &str) -> (StatusCode, bool) {
        let resp = monet::block_on(client.get(uri));
        (resp.status(), resp.headers().contains_key("x-tag"))
    }

    #[test]
    fn the_routers_fallback_runs_through_the_middleware_that_wraps_it() {
        let client = TestClient::new(
            Router::new()
                .at("/page", get(page))
                .fallback(site_fallback)
                .wrap(teapot),
        );
        assert_eq!(send(client.get("/nowhere")).0, StatusCode::IM_A_TEAPOT);
    }

    #[test]
    fn a_404_without_a_fallback_runs_through_the_middleware() {
        let client = TestClient::new(Router::new().at("/page", get(page)).wrap(tag));
        assert_eq!(tagged(&client, "/nowhere"), (StatusCode::NOT_FOUND, true));
    }

    #[test]
    fn a_nested_routers_own_middleware_covers_its_fallback() {
        let api = Router::new()
            .at("/users", get(page))
            .fallback(api_fallback)
            .wrap(teapot);
        let client = TestClient::new(Router::new().nest("/api", api).fallback(site_fallback));
        assert_eq!(send(client.get("/api/nope")).0, StatusCode::IM_A_TEAPOT);
        assert_eq!(body(&client, "/nope"), "site fallback for /nope");
    }

    #[test]
    fn a_fallback_added_after_the_middleware_runs_without_it() {
        let client = TestClient::new(
            Router::new()
                .at("/page", get(page))
                .wrap(teapot)
                .fallback(site_fallback),
        );
        assert_eq!(body(&client, "/nowhere"), "site fallback for /nowhere");
    }

    #[test]
    fn merge_keeps_the_fallback_with_its_middleware_in_either_order() {
        let gated = || {
            Router::new()
                .at("/a", get(page))
                .fallback(site_fallback)
                .wrap(teapot)
        };
        let open = || Router::new().at("/b", get(page));
        for client in [gated().merge(open()), open().merge(gated())].map(TestClient::new) {
            assert_eq!(send(client.get("/nowhere")).0, StatusCode::IM_A_TEAPOT);
            assert_eq!(body(&client, "/b"), "page");
        }
    }

    #[test]
    fn merge_without_fallbacks_drops_the_404_middleware_in_either_order() {
        let wrapped = || Router::new().at("/a", get(page)).wrap(tag);
        let plain = || Router::new().at("/b", get(page));
        for client in [wrapped().merge(plain()), plain().merge(wrapped())].map(TestClient::new) {
            assert_eq!(tagged(&client, "/nowhere"), (StatusCode::NOT_FOUND, false));
            assert_eq!(tagged(&client, "/a"), (StatusCode::OK, true));
            assert_eq!(tagged(&client, "/b"), (StatusCode::OK, false));
        }

        let client = TestClient::new(wrapped().merge(plain()).wrap(tag));
        assert_eq!(tagged(&client, "/nowhere"), (StatusCode::NOT_FOUND, true));
    }
}

mod rejections {
    use std::convert::Infallible;

    use bytes::Bytes;
    use http::{HeaderValue, StatusCode, header::CONTENT_TYPE};
    use http_body::Frame;
    use http_body_util::StreamBody;
    use monet::{
        Body, Form, IntoResponse, Json, Path, Request, Router,
        error::{JsonError, Rejection},
        middleware::BodyLimit,
        response::Result,
        router::{get, post},
        test_util::{TestClient, TestRequest, text},
    };
    use serde::Deserialize;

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

    fn post_body<'a>(
        client: &'a TestClient,
        uri: &str,
        content_type: &'static str,
        body: impl Into<Body>,
    ) -> TestRequest<'a> {
        client
            .post(uri)
            .header(CONTENT_TYPE, content_type)
            .body(body)
    }

    fn send(req: TestRequest<'_>) -> (StatusCode, Option<HeaderValue>, String) {
        monet::block_on(async {
            let resp = req.await;
            let status = resp.status();
            let content_type = resp.headers().get(CONTENT_TYPE).cloned();
            (status, content_type, text(resp).await)
        })
    }

    fn status(req: TestRequest<'_>) -> StatusCode {
        send(req).0
    }

    #[test]
    fn a_body_that_fails_to_deserialize_gets_a_422_as_json_or_as_a_form() {
        let client = TestClient::new(
            Router::new()
                .at("/json", post(json))
                .at("/form", post(form)),
        );
        let json = post_body(&client, "/json", "application/json", r#"{"age":"old"}"#);
        let form = post_body(
            &client,
            "/form",
            "application/x-www-form-urlencoded",
            "age=old",
        );
        assert_eq!(status(json), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(status(form), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn json_that_does_not_parse_gets_a_400() {
        let client = TestClient::new(Router::new().at("/json", post(json)));
        for body in [r#"{"age":"#, r#"{age: 3}"#, r#"{"age":3} trailing"#] {
            let req = post_body(&client, "/json", "application/json", body);
            assert_eq!(status(req), StatusCode::BAD_REQUEST, "{body}");
        }
    }

    #[test]
    fn a_form_in_the_query_string_that_fails_to_deserialize_gets_a_400() {
        let client = TestClient::new(Router::new().at("/form", get(form)));
        let req = client.get("/form?age=old");
        assert_eq!(status(req), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn query_params_and_into_form_read_a_repeated_key_the_same_way() {
        #[derive(Deserialize)]
        struct Tags {
            tag: Vec<String>,
        }
        async fn tags_from_query(req: Request) -> Result<String> {
            let monet::Query(Tags { tag }) = req.query_params()?;
            Ok(tag.join(","))
        }
        async fn tags_from_form(req: Request) -> Result<String> {
            let Form(Tags { tag }) = req.into_form().await?;
            Ok(tag.join(","))
        }
        let client = TestClient::new(
            Router::new()
                .at("/query", get(tags_from_query))
                .at("/form", get(tags_from_form).post(tags_from_form)),
        );
        for uri in ["/query?tag=a&tag=b", "/form?tag=a&tag=b"] {
            assert_eq!(send(client.get(uri)).2, "a,b");
        }
        let body = post_body(
            &client,
            "/form",
            "application/x-www-form-urlencoded",
            "tag=a&tag=b",
        );
        assert_eq!(send(body).2, "a,b");
    }

    #[test]
    fn a_rejection_is_plain_text() {
        let client = TestClient::new(Router::new().at("/json", post(json)));
        let req = post_body(&client, "/json", "text/plain", "{}");
        let (status, content_type, body) = send(req);
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(content_type.unwrap(), "text/plain; charset=utf-8");
        assert_eq!(
            body,
            "Expected a request with `Content-Type: application/json`"
        );
    }

    #[test]
    fn json_and_forms_accept_a_content_type_with_parameters_a_suffix_or_another_case() {
        let client = TestClient::new(
            Router::new()
                .at("/json", post(json))
                .at("/form", post(form)),
        );
        for content_type in [
            "application/json; charset=utf-8",
            "application/json;charset=UTF-8",
            "Application/JSON",
            "application/problem+json",
            "application/cloudevents+json; charset=utf-8",
        ] {
            let req = post_body(&client, "/json", content_type, r#"{"age":3}"#);
            assert_eq!(send(req).2, "3", "{content_type}");
        }
        for content_type in [
            "application/x-www-form-urlencoded; charset=UTF-8",
            "Application/X-WWW-Form-Urlencoded",
        ] {
            let req = post_body(&client, "/form", content_type, "age=3");
            assert_eq!(send(req).2, "3", "{content_type}");
        }
    }

    #[test]
    fn a_content_type_that_only_looks_like_json_gets_a_415() {
        let client = TestClient::new(Router::new().at("/json", post(json)));
        for content_type in [
            "application/jsonx",
            "application/json-seq",
            "text/json",
            "text/problem+json",
            "not a type",
        ] {
            let req = post_body(&client, "/json", content_type, r#"{"age":3}"#);
            assert_eq!(
                status(req),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{content_type}"
            );
        }
    }

    #[test]
    fn a_body_over_the_default_limit_gets_a_413() {
        let client = TestClient::new(Router::new().at("/bytes", post(bytes)));
        let at_limit = post_body(
            &client,
            "/bytes",
            "application/octet-stream",
            vec![0; 2 << 20],
        );
        let over_limit = post_body(
            &client,
            "/bytes",
            "application/octet-stream",
            vec![0; (2 << 20) + 1],
        );
        assert_eq!(send(at_limit).2, (2 << 20).to_string());
        assert_eq!(status(over_limit), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn a_body_without_a_length_is_cut_off_at_the_limit() {
        let client = TestClient::new(Router::new().at("/bytes", post(bytes)).wrap(BodyLimit(10)));
        let chunks = (0..3).map(|_| Ok::<_, Infallible>(Frame::data(Bytes::from_static(b"1234"))));
        let body = Body::new(StreamBody::new(monet::stream::iter(chunks)));
        let req = client.post("/bytes").body(body);
        assert_eq!(status(req), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn body_limit_changes_the_limit_for_the_routes_it_wraps() {
        let client = TestClient::new(
            Router::new()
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
                ),
        );
        let body = || vec![0; 3 << 20];
        let big = post_body(&client, "/big/bytes", "application/octet-stream", body());
        let default = post_body(&client, "/bytes", "application/octet-stream", body());
        let small = post_body(&client, "/small/bytes", "application/octet-stream", "12345");
        assert_eq!(status(big), StatusCode::OK);
        assert_eq!(status(default), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(status(small), StatusCode::PAYLOAD_TOO_LARGE);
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

        let client = TestClient::new(Router::new().at("/user", get(user)));
        let req = client.get("/user");
        assert_eq!(status(req), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn a_handler_can_mix_monet_errors_status_codes_and_its_own_errors() {
        struct NotFound;
        impl IntoResponse for NotFound {
            fn into_response(self) -> monet::Response {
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

        let client = TestClient::new(Router::new().at("/balance", post(balance)));
        let ask = |body: &'static str| post_body(&client, "/balance", "application/json", body);
        assert_eq!(send(ask(r#"{"user":"alice"}"#)).2, "42");
        assert_eq!(
            status(ask(r#"{"user":"bob"}"#)),
            StatusCode::PAYMENT_REQUIRED
        );
        assert_eq!(status(ask(r#"{"user":"carol"}"#)), StatusCode::NOT_FOUND);
        let not_json = post_body(&client, "/balance", "text/plain", "{}");
        assert_eq!(status(not_json), StatusCode::UNSUPPORTED_MEDIA_TYPE);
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
            fn into_response(self) -> monet::Response {
                (self.0, format!("error: {}", self.1)).into_response()
            }
        }

        async fn api(req: Request) -> std::result::Result<&'static str, ApiError> {
            let Json(_) = req.into_json::<Signup>().await?;
            Ok("ok")
        }

        let client = TestClient::new(Router::new().at("/api", post(api)));
        let req = post_body(&client, "/api", "application/json", r#"{"age":"old"}"#);
        let (status, _, body) = send(req);
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            body.starts_with("error: Failed to deserialize the JSON body"),
            "{body}"
        );
    }

    #[test]
    fn a_handler_can_match_the_errors_of_one_method() {
        async fn lenient(req: Request) -> monet::Response {
            match req.into_json::<Signup>().await {
                Ok(_) => "ok".into_response(),
                Err(JsonError::MissingContentType) => "please send JSON".into_response(),
                Err(err) => err.into_response(),
            }
        }

        let client = TestClient::new(Router::new().at("/lenient", post(lenient)));
        let req = post_body(&client, "/lenient", "text/plain", "{}");
        assert_eq!(send(req).2, "please send JSON");
    }
}
