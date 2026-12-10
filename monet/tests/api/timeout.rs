use std::time::Duration;

use http::StatusCode;
use monet::{Request, Router, middleware::Timeout, router::get, test_util::TestClient};

async fn slow(_req: Request) -> &'static str {
    monet::rt::time::sleep(Duration::from_secs(5)).await;
    "slow"
}

async fn fast(_req: Request) -> &'static str {
    "fast"
}

fn status(client: &TestClient, uri: &str) -> StatusCode {
    monet::block_on(client.get(uri)).status()
}

#[test]
fn a_request_that_runs_out_of_time_gets_the_timeouts_status() {
    let limit = Duration::from_millis(50);
    let client = TestClient::new(
        Router::new()
            .at("/slow", get(slow))
            .at("/fast", get(fast))
            .wrap(Timeout::new(limit)),
    );
    assert_eq!(status(&client, "/fast"), StatusCode::OK);
    assert_eq!(status(&client, "/slow"), StatusCode::SERVICE_UNAVAILABLE);

    let client = TestClient::new(
        Router::new()
            .at("/slow", get(slow))
            .wrap(Timeout::new(limit).status(StatusCode::GATEWAY_TIMEOUT)),
    );
    assert_eq!(status(&client, "/slow"), StatusCode::GATEWAY_TIMEOUT);
}
