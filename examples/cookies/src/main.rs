use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use http::StatusCode;
use monet::{
    Form, Html, IntoResponse, Redirect, Request, Response, Router, States, View,
    cookie::{self, Cookie, SameSite},
    get, post, render,
    response::Result,
};
use serde::Deserialize;

const SESSION: &str = "session";
const SESSION_LIFETIME: Duration = Duration::from_secs(60 * 60);
const THEME: &str = "theme";

struct Session {
    user: String,
    expires: Instant,
}

/// The sessions by id, shared by all workers, because a client's next request can reach any of
/// them. The cookie holds only the id, so a client can't change who it is logged in as.
#[derive(Clone, Default)]
struct Sessions(Arc<Mutex<HashMap<String, Session>>>);

impl Sessions {
    fn create(&self, user: String) -> String {
        // Anyone who guesses an id is logged in, so it must come from a secure random source.
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("the system has a random source");
        let id = format!("{:032x}", u128::from_ne_bytes(bytes));

        let now = Instant::now();
        let expires = now + SESSION_LIFETIME;
        let mut sessions = self.0.lock().unwrap();
        sessions.retain(|_, session| session.expires > now);
        sessions.insert(id.clone(), Session { user, expires });
        id
    }

    /// The user that the request is logged in as. `Max-Age` only asks the browser to forget the
    /// cookie, so the server checks the time too.
    fn user(&self, req: &Request) -> Option<String> {
        let cookie = req.cookie(SESSION)?;
        let sessions = self.0.lock().unwrap();
        let session = sessions.get(cookie.value())?;
        (session.expires > Instant::now()).then(|| session.user.clone())
    }
}

async fn home(req: Request, sessions: &Sessions) -> Result<Html> {
    // A client can send any value, so only a known one reaches the page.
    let theme = match req.cookie(THEME) {
        Some(theme) if theme.value() == "dark" => "dark",
        _ => "light",
    };
    Ok(render!("index.html", theme, user => sessions.user(&req))?)
}

async fn me(req: Request, sessions: &Sessions) -> Response {
    match sessions.user(&req) {
        Some(user) => user.into_response(),
        None => (StatusCode::UNAUTHORIZED, "not logged in").into_response(),
    }
}

#[derive(Deserialize)]
struct Login {
    user: String,
}

/// A real app checks a password here.
async fn login(req: Request, sessions: &Sessions) -> Result<Response> {
    let Form(Login { user }) = req.into_form().await?;
    if user.trim().is_empty() {
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, "the name is empty").into_response());
    }
    let id = sessions.create(user);
    let cookie = Cookie::build((SESSION, id))
        // add `.secure(true)` when behind HTTPS
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(cookie::time::Duration::seconds(
            SESSION_LIFETIME.as_secs() as i64
        ));
    Ok((cookie, Redirect::to("/")).into_response())
}

async fn logout(req: Request, sessions: &Sessions) -> Response {
    if let Some(cookie) = req.cookie(SESSION) {
        sessions.0.lock().unwrap().remove(cookie.value());
    }
    let removal = Cookie::build(SESSION).path("/").removal();
    (removal, Redirect::to("/")).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    Light,
    Dark,
}

#[derive(Deserialize)]
struct Preferences {
    theme: Theme,
}

/// A preference isn't a secret, so the cookie holds the value itself.
async fn set_theme(req: Request) -> Result<impl IntoResponse> {
    let Form(Preferences { theme }) = req.into_form().await?;
    let value = match theme {
        Theme::Light => "light",
        Theme::Dark => "dark",
    };
    let cookie = Cookie::build((THEME, value))
        .path("/")
        .same_site(SameSite::Lax)
        .max_age(cookie::time::Duration::days(365));
    Ok((cookie, Redirect::to("/")))
}

fn main() {
    let sessions = Sessions::default();
    let view = View::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"));

    monet::Server::new(move || {
        let router = Router::new()
            .at("/", get(home))
            .at("/me", get(me))
            .at("/login", post(login))
            .at("/logout", post(logout))
            .at("/theme", post(set_theme));
        (
            router,
            States::new().add(sessions.clone()).add(view.clone()),
        )
    })
    .bind("127.0.0.1:9527")
    .run();
}
