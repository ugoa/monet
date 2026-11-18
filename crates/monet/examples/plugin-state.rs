//! Using middleware from plugins that keep their data in their own state type.
//!
//! A plugin ships a small state type of its own (here `VisitState` and `AuditState`) and a
//! middleware that asks for it by type. The app adds the plugin's state to its `StateSet` and calls
//! `wrap_by`. Nothing else connects them: the app needs no root struct, and the plugin knows
//! nothing about the app. The handlers can read the plugin's data like any other state.
//!
//! The two modules below play the role of two plugin crates. Each shows one way to write a
//! middleware:
//!
//! 1. an `async fn(Request, Chain, &PluginState)`: the router finds the state, and checks at
//!    startup that it was added;
//! 2. a type that implements `Middleware`, and looks its state up in the `StateSet` itself. It lists
//!    what it needs in `need`, so that the startup check covers it too.
//!
//! Plugin state is per worker, like all state that the factory builds.
//!
//! Try:
//!   curl 0.0.0.0:9527/
//!   curl 0.0.0.0:9527/page
//!   curl 0.0.0.0:9527/stats

use monet::{Request, Router, StateSet, get};

// ---- plugin 1: counts requests. The middleware is an `async fn` ----
mod visit_counter {
    use std::cell::Cell;

    use monet::{Chain, Request, Response};

    #[derive(Default)]
    pub struct VisitState {
        total: Cell<u64>,
    }

    impl VisitState {
        pub fn total(&self) -> u64 {
            self.total.get()
        }
    }

    pub async fn count_visits(req: Request, chain: Chain<'_>, visits: &VisitState) -> Response {
        visits.total.set(visits.total.get() + 1);
        chain.next(req).await
    }
}

// ---- plugin 2: records the path of each request. The middleware implements `Middleware` ----
mod audit_log {
    use std::cell::RefCell;

    use monet::{
        Chain, Middleware, Request, StateSet, handler::ResponseFuture, state::StateMetadata,
    };

    #[derive(Default)]
    pub struct AuditState {
        entries: RefCell<Vec<String>>,
    }

    impl AuditState {
        pub fn entries(&self) -> Vec<String> {
            self.entries.borrow().clone()
        }
    }

    pub struct Audit;

    impl Middleware for Audit {
        fn transform<'a>(
            &'a self,
            states: &'a StateSet,
            req: Request,
            chain: Chain<'a>,
        ) -> ResponseFuture<'a> {
            Box::pin(async move {
                let audit = states.expect::<AuditState>();
                // Keep the borrow short: never hold a `RefCell` borrow across an `.await`.
                audit
                    .entries
                    .borrow_mut()
                    .push(req.uri().path().to_string());
                chain.next(req).await
            })
        }

        // The state that `transform` looks up. The server checks it before it starts.
        fn need(&self, out: &mut Vec<StateMetadata>) {
            out.push(StateMetadata::of::<AuditState>());
        }
    }
}

// ---- the app ----
use audit_log::{Audit, AuditState};
use visit_counter::{VisitState, count_visits};

async fn page(_req: Request) -> &'static str {
    "a page"
}

// Takes both plugin states, and reads the data that the plugins wrote.
async fn stats(_req: Request, visits: &VisitState, audit: &AuditState) -> String {
    format!(
        "{} visit(s) so far\naudit log: {:?}",
        visits.total(),
        audit.entries()
    )
}

fn main() {
    let addr = "0.0.0.0:9527";
    println!("Server running at: {}", addr);

    monet::Server::new(|| {
        let router = Router::new()
            .at("/", get(page))
            .at("/page", get(page))
            .at("/stats", get(stats))
            // The router finds each plugin's state by type.
            .wrap_by(count_visits)
            .wrap_by(Audit);

        let states = StateSet::new()
            .with(VisitState::default())
            .with(AuditState::default());
        (router, states)
    })
    .bind(addr)
    .run()
}
