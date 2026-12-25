use monet::{
    Request, Router,
    middleware::RequestId,
    router::get,
    test_util::{TestClient, text},
};

/// Answers with the id that the handler sees.
async fn echo(req: Request) -> String {
    let id = req.headers().get("x-request-id").expect("an id");
    id.to_str().unwrap().to_owned()
}

/// Tells whether the handler sees an id.
async fn has_id(req: Request) -> &'static str {
    match req.headers().contains_key("x-request-id") {
        true => "an id",
        false => "no id",
    }
}

fn client(request_id: RequestId) -> TestClient {
    TestClient::new(Router::new().at("/", get(echo)).wrap(request_id))
}

/// The id that the response sends back, and the one that the handler saw.
fn ids(client: &TestClient, sent: Option<&str>) -> (String, String) {
    let mut req = client.get("/");
    if let Some(id) = sent {
        req = req.header("x-request-id", id);
    }
    let response = monet::block_on(req);
    let returned = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let seen = monet::block_on(text(response));
    (returned, seen)
}

#[test]
fn a_request_without_an_id_gets_a_new_one() {
    let client = client(RequestId::new());
    let (first, seen) = ids(&client, None);
    assert_eq!(first, seen);
    let (prefix, count) = first.split_once('-').expect("prefix-count");
    assert_eq!(prefix.len(), 16);
    assert_eq!(count, "1");
    assert_eq!(ids(&client, None).0, format!("{prefix}-2"));
}

#[test]
fn a_valid_id_is_kept() {
    let client = client(RequestId::new());
    let long = "a".repeat(1000);
    for id in ["abc-123", long.as_str()] {
        assert_eq!(ids(&client, Some(id)), (id.to_owned(), id.to_owned()));
    }
}

#[test]
fn an_id_that_is_not_valid_is_replaced() {
    let client = client(RequestId::new());
    for bad in ["", "has space", "line\tbreak"] {
        let (returned, seen) = ids(&client, Some(bad));
        assert_ne!(returned, bad);
        assert_eq!(returned, seen);
    }
}

#[test]
fn make_id_makes_the_new_ids() {
    let client = client(RequestId::new().make_id(|req| format!("orders{}", req.uri().path())));
    assert_eq!(ids(&client, None).0, "orders/");
    assert_eq!(ids(&client, Some("abc-123")).0, "abc-123");
}

#[test]
fn a_request_whose_id_from_make_id_is_not_valid_has_none() {
    let request_id = RequestId::new().make_id(|_req| "not valid".into());
    let client = TestClient::new(Router::new().at("/", get(has_id)).wrap(request_id));
    for sent in [None, Some("not valid either")] {
        let mut req = client.get("/");
        if let Some(id) = sent {
            req = req.header("x-request-id", id);
        }
        let response = monet::block_on(req);
        assert!(!response.headers().contains_key("x-request-id"));
        assert_eq!(monet::block_on(text(response)), "no id");
    }
}
