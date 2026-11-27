//! How monet rejects a request that it can't read, and how a handler reports its own failures.
//!
//! Run it with `cargo run -p handle-errors`, then try these in another terminal. It listens on
//! `127.0.0.1:9527`. The server logs every rejection under the `monet::rejection` target: a 4xx at
//! TRACE, and a 5xx, which means a bug in the app, at ERROR.
//!
//! ```sh
//! # Each request method has its own error, and each error has its own status.
//! J='content-type: application/json'
//! curl -i -H "$J" -d '{"name":"bob","age":30}' 127.0.0.1:9527/signup       # 200
//! curl -i -d '{"name":"bob","age":30}' 127.0.0.1:9527/signup               # 415: not JSON
//! curl -i -H "$J" -d '{"name":' 127.0.0.1:9527/signup                       # 400: broken JSON
//! curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/signup     # 422: wrong type
//! curl -i -d 'name=bob&age=old' 127.0.0.1:9527/signup-form                  # 422: wrong type
//! curl -i '127.0.0.1:9527/search?page=two'                                  # 400
//! curl -i 127.0.0.1:9527/users/abc                                          # 400
//!
//! # A body is read up to 2 MiB, unless `BodyLimit` sets another limit.
//! head -c 3000000 /dev/zero | curl -i --data-binary @- 127.0.0.1:9527/upload      # 413
//! head -c 3000000 /dev/zero | curl -i --data-binary @- 127.0.0.1:9527/big/upload  # 200
//!
//! # One handler uses `?` on monet's errors, the app's own error and a `StatusCode`.
//! curl -i 127.0.0.1:9527/balance/alice                                      # 200
//! curl -i 127.0.0.1:9527/balance/bob                                        # 402
//! curl -i 127.0.0.1:9527/balance/carol                                      # 404
//!
//! # The app's own error format, built from the status and the message of monet's error.
//! curl -i -H "$J" -d '{"name":"bob","age":"old"}' 127.0.0.1:9527/api/signup # 422, as JSON
//!
//! # A handler matches only the errors that its request method can return.
//! curl -i -d '{"name":"bob","age":30}' 127.0.0.1:9527/strict-signup        # 415, its own text
//!
//! # An app error type derived with thiserror. Each variant picks its status, and monet's errors
//! # convert into it with `#[from]`.
//! T='127.0.0.1:9527/transfer'
//! curl -i -H "$J" -d '{"from":"alice","to":"bob","amount":10}' $T          # 200
//! curl -i -H "$J" -d '{"from":"alice","to":"zed","amount":10}' $T          # 404: no such account
//! curl -i -H "$J" -d '{"from":"bob","to":"alice","amount":10}' $T          # 409: not enough money
//! curl -i -H "$J" -d '{"from":"vault","to":"alice","amount":10}' $T        # 500: the cause is logged
//! curl -i -H "$J" -d '{"from":"alice"}' $T                                  # 422: from monet
//!
//! # An app error built on anyhow, so that `?` works on any error. monet's errors keep their own
//! # 4xx, even behind `.context(..)`. Any other error isn't the client's fault: the client gets a
//! # bare 500, and the log gets the whole chain of causes.
//! curl -i 127.0.0.1:9527/reports/2024                                       # 200
//! curl -i 127.0.0.1:9527/reports/2025                                       # 500: corrupt data
//! curl -i 127.0.0.1:9527/reports/1999                                       # 404
//! curl -i 127.0.0.1:9527/reports/last-year                                  # 400: from monet
//!
//! # Bugs in the app are 500s, and are logged at ERROR.
//! curl -i 127.0.0.1:9527/route-bug  # the route has no path parameters
//! curl -i 127.0.0.1:9527/panic      # the handler panics; the connection stays open
//! ```

use std::io;

use anyhow::Context;
use http::StatusCode;
use monet::{
    BodyLimit, Form, IntoResponse, Json, JsonError, Path, Rejection, Request, Response, Router,
    get, post, response::Result, types::Query,
};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Signup {
    name: String,
    age: u8,
}

async fn signup(req: Request) -> Result<String> {
    let Json(Signup { name, age }) = req.into_json().await?;
    Ok(format!("{name} is {age}\n"))
}

async fn signup_form(req: Request) -> Result<String> {
    let Form(Signup { name, age }) = req.into_form().await?;
    Ok(format!("{name} is {age}\n"))
}

#[derive(Deserialize)]
struct Search {
    page: u32,
}

async fn search(req: Request) -> Result<String> {
    let Query(Search { page }) = req.query_params()?;
    Ok(format!("page {page}\n"))
}

#[derive(Deserialize)]
struct UserId {
    id: u32,
}

async fn user(req: Request) -> Result<String> {
    let Path(UserId { id }) = req.path()?;
    Ok(format!("user {id}\n"))
}

async fn upload(req: Request) -> Result<String> {
    let body = req.into_bytes().await?;
    Ok(format!("stored {} bytes\n", body.len()))
}

enum AccountError {
    NotFound(String),
}

impl IntoResponse for AccountError {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound(user) => (StatusCode::NOT_FOUND, format!("no account for {user}\n")),
        }
        .into_response()
    }
}

fn find_balance(user: &str) -> std::result::Result<u64, AccountError> {
    match user {
        "alice" => Ok(42),
        "bob" => Ok(0),
        _ => Err(AccountError::NotFound(user.to_owned())),
    }
}

#[derive(Deserialize)]
struct Owner {
    user: String,
}

async fn balance(req: Request) -> Result<String> {
    let Path(Owner { user }) = req.path()?;
    let balance = find_balance(&user)?;
    if balance == 0 {
        return Err(StatusCode::PAYMENT_REQUIRED.into());
    }
    Ok(format!("{user} has {balance}\n"))
}

/// The app's own format for monet's errors. `Rejection` covers every one of them, so `?` works on
/// any request method.
struct ApiError {
    status: StatusCode,
    message: String,
}

impl<E: Rejection> From<E> for ApiError {
    fn from(err: E) -> Self {
        Self {
            status: err.status(),
            message: err.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

async fn api_signup(req: Request) -> std::result::Result<String, ApiError> {
    let Json(Signup { name, age }) = req.into_json().await?;
    Ok(format!("{name} is {age}\n"))
}

async fn strict_signup(req: Request) -> Response {
    match req.into_json::<Signup>().await {
        Ok(Json(Signup { name, age })) => format!("{name} is {age}\n").into_response(),
        Err(JsonError::MissingContentType) => {
            let msg = "send the signup as JSON, with `content-type: application/json`\n";
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, msg).into_response()
        }
        Err(err) => err.into_response(),
    }
}

#[derive(Debug, thiserror::Error)]
enum TransferError {
    #[error(transparent)]
    Request(#[from] JsonError),
    #[error("no account named `{0}`")]
    UnknownAccount(String),
    #[error("`{account}` has {balance}, which is less than {amount}")]
    InsufficientFunds {
        account: String,
        balance: u64,
        amount: u64,
    },
    #[error("the ledger is unavailable")]
    Ledger(#[from] io::Error),
}

impl IntoResponse for TransferError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Request(err) => return err.into_response(),
            Self::Ledger(_) => return AppError::from(self).into_response(),
            Self::UnknownAccount(_) => StatusCode::NOT_FOUND,
            Self::InsufficientFunds { .. } => StatusCode::CONFLICT,
        };
        (status, format!("{self}\n")).into_response()
    }
}

#[derive(Deserialize)]
struct Transfer {
    from: String,
    to: String,
    amount: u64,
}

fn ledger_balance(account: &str) -> io::Result<Option<u64>> {
    match account {
        "alice" => Ok(Some(42)),
        "bob" => Ok(Some(0)),
        "vault" => Err(io::Error::other("the ledger file is locked")),
        _ => Ok(None),
    }
}

async fn transfer(req: Request) -> std::result::Result<String, TransferError> {
    let Json(Transfer { from, to, amount }) = req.into_json().await?;
    let unknown = |account: &str| TransferError::UnknownAccount(account.to_owned());
    let balance = ledger_balance(&from)?.ok_or_else(|| unknown(&from))?;
    ledger_balance(&to)?.ok_or_else(|| unknown(&to))?;
    if balance < amount {
        return Err(TransferError::InsufficientFunds {
            account: from,
            balance,
            amount,
        });
    }
    Ok(format!("moved {amount} from {from} to {to}\n"))
}

/// A catch-all error: `?` turns any error into it, through `anyhow::Error`.
///
/// That includes monet's errors, which are usually the client's mistake, so `find_rejection`
/// looks for one in the error and its causes and answers with its own response. Anything else
/// isn't the client's fault: the client gets a bare 500, so no internal detail leaks, and the log
/// gets the error with all its causes.
struct AppError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        monet::find_rejection(self.0.as_ref()).unwrap_or_else(|| {
            tracing::error!("{:#}", self.0);
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        })
    }
}

fn load_report(year: u32) -> anyhow::Result<Option<u64>> {
    let stored = match year {
        2024 => "1200",
        2025 => "12OO",
        _ => return Ok(None),
    };
    let total = stored
        .parse()
        .with_context(|| format!("the stored report for {year} is corrupt"))?;
    Ok(Some(total))
}

#[derive(Deserialize)]
struct Year {
    year: u32,
}

async fn report(req: Request) -> std::result::Result<Response, AppError> {
    // The context doesn't hide monet's error: the client still gets its 400.
    let Path(Year { year }) = req.path().context("reading the year of the report")?;
    let Some(total) = load_report(year)? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    Ok(format!("{year}: {total}\n").into_response())
}

async fn route_bug(req: Request) -> Result<String> {
    let Path(UserId { id }) = req.path()?;
    Ok(format!("user {id}\n"))
}

async fn panic(_req: Request) -> String {
    let items: Vec<u32> = Vec::new();
    format!("the first item is {}\n", items[0])
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter("info,monet::rejection=trace")
        .init();

    monet::Server::new(|| {
        Router::new()
            .at("/signup", post(signup))
            .at("/signup-form", post(signup_form))
            .at("/search", get(search))
            .at("/users/{id}", get(user))
            .at("/upload", post(upload))
            .nest(
                "/big",
                Router::new()
                    .at("/upload", post(upload))
                    .wrap(BodyLimit(16 * 1024 * 1024)),
            )
            .at("/balance/{user}", get(balance))
            .at("/api/signup", post(api_signup))
            .at("/strict-signup", post(strict_signup))
            .at("/transfer", post(transfer))
            .at("/reports/{year}", get(report))
            .at("/route-bug", get(route_bug))
            .at("/panic", get(panic))
    })
    .bind("127.0.0.1:9527")
    .run();
}
