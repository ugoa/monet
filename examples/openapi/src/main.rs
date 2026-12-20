use std::sync::{Arc, Mutex};

use monet::http::StatusCode;
use monet::{
    Json, Path, Request, Router, State,
    response::Result,
    router::{get, post},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};

#[derive(Clone, Serialize, ToSchema)]
struct User {
    id: usize,
    name: String,
}

#[derive(Deserialize, ToSchema)]
struct NewUser {
    #[schema(example = "alice")]
    name: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
struct UserId {
    /// The number that `POST /users` returned.
    id: usize,
}

#[derive(Clone, Default)]
struct Users(Arc<Mutex<Vec<User>>>);

/// Adds a user.
#[utoipa::path(
    post,
    path = "/users",
    request_body = NewUser,
    responses(
        (status = 201, description = "The new user", body = User),
        (status = "4XX", description = "The body is not a valid `NewUser`", body = String),
    ),
)]
async fn create_user(req: Request, users: &Users) -> Result<(StatusCode, Json<User>)> {
    let Json(NewUser { name }) = req.into_json().await?;
    let mut users = users.0.lock().unwrap();
    let id = users.len() + 1;
    let user = User { id, name };
    users.push(user.clone());
    Ok((StatusCode::CREATED, Json(user)))
}

/// Finds a user.
#[utoipa::path(
    get,
    path = "/users/{id}",
    params(UserId),
    responses(
        (status = 200, description = "The user", body = User),
        (status = 400, description = "The id is not a number", body = String),
        (status = 404, description = "No user has this id"),
    ),
)]
async fn get_user(req: Request, users: &Users) -> Result<Json<User>> {
    let Path(UserId { id }) = req.path()?;
    let users = users.0.lock().unwrap();
    let user = users.iter().find(|user| user.id == id);
    Ok(Json(user.cloned().ok_or(StatusCode::NOT_FOUND)?))
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Users",
        description = "Adds and finds users",
        version = "1.0.0",
        license(name = "MIT"),
    ),
    paths(create_user, get_user)
)]
struct ApiDoc;

async fn openapi(_req: Request) -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

fn main() {
    tracing_subscriber::fmt().init();

    let users = Users::default();
    monet::Server::new(move || {
        let router = Router::new()
            .at("/users", post(create_user))
            .at("/users/{id}", get(get_user))
            .at("/openapi.json", get(openapi));
        (router, State::new().add(users.clone()))
    })
    .bind("127.0.0.1:9527")
    .run();
}
