use std::{
    cell::Cell,
    thread,
    time::{Duration, Instant},
};

use monet::{
    Request, Router, ShutdownHandle, State, Worker, fc::prelude::*, router::get, rt::time::sleep,
};

/// Each worker builds its own, so a plain `Cell` is enough.
#[derive(Default)]
struct Visits(Cell<u64>);

impl Visits {
    fn count(&self) -> u64 {
        self.0.set(self.0.get() + 1);
        self.0.get()
    }
}

async fn home(_req: Request, visits: &Visits) -> String {
    let worker = thread::current().name().unwrap_or_default().to_owned();
    format!("{worker} has served {} visit(s)\n", visits.count())
}

async fn load(what: &str, visits: &Visits) -> String {
    sleep(Duration::from_millis(500)).await;
    format!("{what}, as of visit {}", visits.0.get())
}

async fn dashboard(_req: Request, visits: &Visits, worker: &Worker) -> String {
    visits.count();
    let (users, orders) = (load("users", visits), load("orders", visits)).join().await;

    worker.spawn(async |visits: &Visits| {
        sleep(Duration::from_secs(1)).await;
        println!("dashboard sent; {} visit(s) on this worker", visits.0.get());
    });

    format!("{users}\n{orders}\n")
}

fn main() {
    tracing_subscriber::fmt().init();

    let started = Instant::now();

    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(home))
            .at("/dashboard", get(dashboard));
        (router, State::new().add(Visits::default()))
    })
    .bind("127.0.0.1:9527")
    .spawn(async |shutdown: &ShutdownHandle| {
        shutdown.started().await;
        sleep(Duration::from_secs(1)).await;
        println!("cleaned up after {:?}", started.elapsed());
    })
    .run();
}
