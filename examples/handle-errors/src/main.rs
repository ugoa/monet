use std::io;

use anyhow::Context;
use monet::http::StatusCode;
use monet::{
    IntoResponse, Json, Path, Request, Response, Router,
    error::{JsonError, Rejection},
    middleware::BodyLimit,
    response::Result,
    router::{get, post},
};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Signup {
    name: String,
    age: u8,
}

/// monet's errors carry their own status, so `?` is enough.
async fn signup(req: Request) -> Result<String> {
    let Json(Signup { name, age }) = req.into_json().await?;
    Ok(format!("{name} is {age}\n"))
}

async fn upload(req: Request) -> Result<String> {
    let body = req.into_bytes().await?;
    Ok(format!("stored {} bytes\n", body.len()))
}

/// An error of the app's own, which picks its response.
struct NoAccount(String);

impl IntoResponse for NoAccount {
    fn into_response(self) -> Response {
        (
            StatusCode::NOT_FOUND,
            format!("no account for {}\n", self.0),
        )
            .into_response()
    }
}

#[derive(Deserialize)]
struct Owner {
    user: String,
}

async fn balance(req: Request) -> Result<String> {
    let Path(Owner { user }) = req.path()?;
    let balance = match user.as_str() {
        "alice" => 42,
        "bob" => 0,
        _ => return Err(NoAccount(user).into()),
    };
    if balance == 0 {
        return Err(StatusCode::PAYMENT_REQUIRED.into());
    }
    Ok(format!("{user} has {balance}\n"))
}

/// The app's own format for every monet error.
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

async fn api_signup(req: Request) -> Result<String, ApiError> {
    let Json(Signup { name, age }) = req.into_json().await?;
    Ok(format!("{name} is {age}\n"))
}

#[derive(Debug, thiserror::Error)]
enum TransferError {
    #[error(transparent)]
    Request(#[from] JsonError),
    #[error("no account named `{0}`")]
    UnknownAccount(String),
    #[error("`{0}` has less than {1}")]
    InsufficientFunds(String, u64),
    #[error("the ledger is unavailable")]
    Ledger(#[from] io::Error),
}

impl IntoResponse for TransferError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Request(err) => return err.into_response(),
            Self::Ledger(_) => return AppError::from(self).into_response(),
            Self::UnknownAccount(_) => StatusCode::NOT_FOUND,
            Self::InsufficientFunds(..) => StatusCode::CONFLICT,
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

async fn transfer(req: Request) -> Result<String, TransferError> {
    let Json(Transfer { from, to, amount }) = req.into_json().await?;
    let unknown = |account: &str| TransferError::UnknownAccount(account.to_owned());
    let balance = ledger_balance(&from)?.ok_or_else(|| unknown(&from))?;
    ledger_balance(&to)?.ok_or_else(|| unknown(&to))?;
    if balance < amount {
        return Err(TransferError::InsufficientFunds(from, amount));
    }
    Ok(format!("moved {amount} from {from} to {to}\n"))
}

/// Takes any error through anyhow. A monet error inside keeps its own response, and anything
/// else is a bare 500, with the whole chain of causes in the log.
struct AppError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        monet::error::find_rejection(self.0.as_ref()).unwrap_or_else(|| {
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

async fn report(req: Request) -> Result<Response, AppError> {
    let Path(Year { year }) = req.path().context("reading the year of the report")?;
    let Some(total) = load_report(year)? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    Ok(format!("{year}: {total}\n").into_response())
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
        let big = Router::new()
            .at("/upload", post(upload))
            .wrap(BodyLimit(16 * 1024 * 1024));
        Router::new()
            .at("/signup", post(signup))
            .at("/upload", post(upload))
            .nest("/big", big)
            .at("/balance/{user}", get(balance))
            .at("/api/signup", post(api_signup))
            .at("/transfer", post(transfer))
            .at("/reports/{year}", get(report))
            .at("/panic", get(panic))
    })
    .bind("127.0.0.1:9527")
    .run();
}
