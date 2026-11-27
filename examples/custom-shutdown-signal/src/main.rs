//! The server chooses its own stop triggers with `shutdown_signal`: SIGTERM, SIGHUP, or an uptime
//! limit of 10 minutes. Each one stops the server gracefully. monet then leaves SIGINT alone, so
//! Ctrl-C still ends the process at once.
//!
//! Run it with `cargo run -p custom-shutdown-signal`, or on compio with
//! `cargo run -p custom-shutdown-signal --features compio`. It prints its pid and listens on
//! `127.0.0.1:9527`. In another terminal:
//!
//! ```sh
//! curl 127.0.0.1:9527/slow &  # a 5s request, then within 5s:
//! kill -HUP <pid>             # the request still gets its answer, then the server stops
//! ```
//!
//! `monet::signal` waits for a signal on whichever runtime monet uses, so the example is the same
//! on both.

use std::{process, time::Duration};

use monet::{Request, Router, fc::prelude::*, get, rt::time::sleep};
use tracing_subscriber::filter::LevelFilter;

async fn slow(_req: Request) -> &'static str {
    sleep(Duration::from_secs(5)).await;
    "done after 5s\n"
}

async fn stop_trigger() {
    let uptime = async {
        sleep(Duration::from_secs(600)).await;
        "the uptime limit"
    };

    #[cfg(unix)]
    let reason = {
        let on = async |signum: i32, name: &'static str| {
            monet::signal(signum)
                .await
                .expect("should listen for the signal");
            name
        };
        (
            on(libc::SIGTERM, "SIGTERM"),
            on(libc::SIGHUP, "SIGHUP"),
            uptime,
        )
            .race()
            .await
    };
    #[cfg(not(unix))]
    let reason = uptime.await;

    println!("stopping gracefully on {reason}");
}

fn main() {
    tracing_subscriber::fmt()
        .with_max_level(LevelFilter::INFO)
        .init();

    println!("pid {}", process::id());
    monet::Server::new(|| Router::new().at("/slow", get(slow)))
        .bind("127.0.0.1:9527")
        .workers(2)
        .shutdown_timeout(Duration::from_secs(10))
        .shutdown_signal(stop_trigger)
        .run();
    println!("the server has stopped");
}
