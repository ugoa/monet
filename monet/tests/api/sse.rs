use std::{future::pending, time::Duration};

use http_body_util::BodyExt;
use monet::{IntoResponse, Sse, sse::Event, stream, stream::StreamExt};
use serde_json::json;

fn text(event: Event) -> String {
    let resp = Sse::new(stream::iter([event]), pending()).into_response();
    monet::block_on(monet::test_util::text(resp))
}

#[test]
fn an_event_has_its_fields_in_the_order_they_were_added() {
    let event = Event::new()
        .event("update")
        .id("7")
        .retry(Duration::from_secs(3))
        .comment("one\ntwo")
        .data("a\r\nb\rc\n");
    assert_eq!(
        text(event),
        "event: update\nid: 7\nretry: 3000\n: one\n: two\n\
         data: a\ndata: b\ndata: c\ndata: \n\n"
    );
    let event = Event::new().json_data(&json!({ "n": "x\ny" })).unwrap();
    assert_eq!(text(event), "data: {\"n\":\"x\\ny\"}\n\n");
}

#[test]
#[should_panic(expected = "line break")]
fn an_event_name_with_a_line_break_panics() {
    let _ = Event::new().event("a\nb");
}

#[test]
fn a_stream_of_events_is_an_event_stream_response() {
    let events = stream::iter([Event::new().data("one"), Event::new().data("two")]);
    let resp = Sse::new(events, pending()).into_response();
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    assert_eq!(resp.headers()["cache-control"], "no-cache");
    let body = monet::block_on(resp.into_body().collect()).unwrap();
    assert_eq!(body.to_bytes(), "data: one\n\ndata: two\n\n");
}

#[test]
fn a_silent_stream_sends_keep_alive_comments() {
    let resp = Sse::new(stream::pending(), pending())
        .keep_alive(Duration::from_millis(20))
        .into_response();
    let mut body = resp.into_body();
    monet::block_on(async {
        for _ in 0..2 {
            let frame = body.frame().await.unwrap().unwrap();
            assert_eq!(frame.into_data().unwrap(), ":\n\n");
        }
    });
}

#[test]
fn events_postpone_the_keep_alive_comment() {
    let interval = Duration::from_millis(50);
    // Ten events 10 ms apart, then silence.
    let events = stream::unfold(0, |n| async move {
        if n == 10 {
            return None;
        }
        monet::rt::time::sleep(Duration::from_millis(10)).await;
        Some((Event::new().data(n.to_string()), n + 1))
    })
    .chain(stream::pending());
    let resp = Sse::new(events, pending())
        .keep_alive(interval)
        .into_response();
    let mut body = resp.into_body();
    monet::block_on(async {
        for n in 0..10 {
            let frame = body.frame().await.unwrap().unwrap();
            assert_eq!(
                frame.into_data().unwrap(),
                format!("data: {n}\n\n"),
                "no comment yet"
            );
        }
        let last_event = std::time::Instant::now();
        let frame = body.frame().await.unwrap().unwrap();
        assert_eq!(frame.into_data().unwrap(), ":\n\n");
        assert!(last_event.elapsed() >= interval - Duration::from_millis(5));
    });
}

#[test]
fn a_stream_ends_when_until_resolves() {
    let resp = Sse::new(stream::pending(), std::future::ready(())).into_response();
    assert_eq!(monet::block_on(monet::test_util::text(resp)), "");
}
