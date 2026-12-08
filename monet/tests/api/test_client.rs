use std::cell::Cell;

use http::{Method, StatusCode};
use monet::{
    Request, Router, States, Worker, get, post,
    test_util::{TestClient, text},
};

struct Hits(Cell<u32>);

fn app() -> (Router, States) {
    let router = Router::new()
        .at(
            "/hits",
            get(async |_: Request, hits: &Hits| hits.0.get().to_string()),
        )
        .at(
            "/later",
            post(async |_: Request, worker: &Worker| {
                // A task that spawns another one, which `run_tasks` waits for too.
                worker.spawn(async |hits: &Hits, worker: &Worker| {
                    hits.0.set(hits.0.get() + 1);
                    // It waits once, so `run_tasks` has to wait for it.
                    worker.spawn(async |hits: &Hits| {
                        futures_lite::future::yield_now().await;
                        hits.0.set(hits.0.get() + 10);
                    });
                });
                StatusCode::ACCEPTED
            }),
        )
        .at(
            "/echo",
            post(async |req: Request| req.into_bytes().await.unwrap()),
        );
    (router, States::new().add(Hits(Cell::new(0))))
}

#[test]
fn a_request_reaches_its_route_with_the_apps_states() {
    monet::block_on(async {
        let client = TestClient::new(app());
        assert_eq!(text(client.get("/hits").await).await, "0");
        assert_eq!(client.get("/nowhere").await.status(), StatusCode::NOT_FOUND);
    });
}

#[test]
fn a_request_built_with_http_carries_its_body() {
    monet::block_on(async {
        let client = TestClient::new(app());
        let req = http::Request::post("/echo")
            .body(String::from("ping"))
            .unwrap();
        assert_eq!(text(client.send(req).await).await, "ping");
    });
}

#[test]
fn tasks_wait_for_run_tasks_and_include_the_ones_they_spawn() {
    monet::block_on(async {
        let client = TestClient::new(app());
        let response = client.post("/later");
        assert_eq!(response.await.status(), StatusCode::ACCEPTED);
        assert_eq!(client.states().expect::<Hits>().0.get(), 0);
        client.run_tasks().await;
        assert_eq!(client.states().expect::<Hits>().0.get(), 11);
    });
}

#[test]
fn a_request_carries_its_method_headers_and_body() {
    async fn describe(req: Request) -> String {
        let tag = req.headers().get("x-tag").cloned();
        let method = req.method().clone();
        let body = req.into_bytes().await.unwrap();
        format!("{method} {tag:?} {body:?}")
    }
    let client = TestClient::new(Router::new().at("/any", monet::router::any(describe)));
    monet::block_on(async {
        let requests = [
            (client.get("/any"), "GET"),
            (client.post("/any"), "POST"),
            (client.put("/any"), "PUT"),
            (client.patch("/any"), "PATCH"),
            (client.delete("/any"), "DELETE"),
            (client.options("/any"), "OPTIONS"),
            (client.request(Method::TRACE, "/any"), "TRACE"),
        ];
        for (req, method) in requests {
            let response = req.header("x-tag", "t").body("b").await;
            assert_eq!(text(response).await, format!("{method} Some(\"t\") b\"b\""));
        }
        // A HEAD gets the headers of the GET, without its body.
        let response = client.head("/any").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(text(response).await, "");
    });
}

#[test]
#[should_panic(expected = "a test request that isn't valid")]
fn awaiting_a_request_with_a_header_that_isnt_valid_panics() {
    let client = TestClient::new(app());
    let _ = monet::block_on(client.get("/hits").header("a b", "c"));
}

#[test]
#[should_panic(expected = "no state of type `api::test_client::Hits`")]
fn a_route_that_needs_a_missing_state_panics_when_it_runs() {
    let (router, _) = app();
    let client = TestClient::new(router);
    monet::block_on(client.get("/hits"));
}
