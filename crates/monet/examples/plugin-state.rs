//! Using middleware from plugins that keep their data in their own state type.
//!
//! A plugin should not know the state type of the apps that use it. So a plugin ships:
//!
//! 1. a small state type of its own (here `VisitState` and `AuditState`), and
//! 2. a middleware that asks for it by type.
//!
//! The app keeps the plugin's state in a field of its own `AppState`, and puts
//! `#[derive(monet::State)]` on it. Then a plain `wrap_by(..)` is enough: the router finds the
//! plugin's state by type. The handlers can read the plugin's data through the same field.
//!
//! The two modules below play the role of two plugin crates. Each shows one way to write a
//! middleware: as an `async fn(Request, &PluginState, Chain)`, and as a type with a bound on its
//! impl: `impl<S: Has<PluginState>> Middleware<S>`.
//!
//! Plugin state lives in `AppState`, so it is per worker, like all state that the factory builds.
//!
//! Try:
//!   curl 0.0.0.0:9527/
//!   curl 0.0.0.0:9527/page
//!   curl 0.0.0.0:9527/stats

use monet::{Router, get};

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

    pub async fn count_visits(req: Request, visits: &VisitState, chain: Chain<'_>) -> Response {
        visits.total.set(visits.total.get() + 1);
        chain.next(req).await
    }
}

// ---- plugin 2: records the path of each request. The middleware implements `Middleware` ----
mod audit_log {
    use std::cell::RefCell;

    use monet::{Chain, Has, Middleware, Request, handler::ResponseFuture};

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

    // The plugin asks for its part of the state with a bound, so the app writes no projection.
    impl<S: Has<AuditState> + 'static> Middleware<S> for Audit {
        fn transform<'a>(
            &'a self,
            state: &'a S,
            req: Request,
            chain: Chain<'a>,
        ) -> ResponseFuture<'a> {
            Box::pin(async move {
                let audit: &AuditState = state.get();
                // Keep the borrow short: never hold a `RefCell` borrow across an `.await`.
                audit
                    .entries
                    .borrow_mut()
                    .push(req.uri().path().to_string());
                chain.next(req).await
            })
        }
    }
}

// ---- the app ----
use audit_log::{Audit, AuditState};
use visit_counter::{VisitState, count_visits};

#[derive(Default, monet::State)]
struct AppState {
    visits: VisitState, // owned by the visit_counter plugin
    audit: AuditState,  // owned by the audit_log plugin
}

async fn page() -> &'static str {
    "a page"
}

// The handler reads the data that the plugins wrote.
async fn stats(app: &AppState) -> String {
    format!(
        "{} visit(s) so far\naudit log: {:?}",
        app.visits.total(),
        app.audit.entries()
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
            // The router finds each plugin's state in `AppState` by type.
            .wrap_by(count_visits)
            .wrap_by(Audit);

        (router, AppState::default())
    })
    .bind(addr)
    .run()
}
