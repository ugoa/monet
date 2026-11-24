//! The store on compio, through Diesel. Diesel's calls block, so each one runs in compio's thread
//! pool, and the worker thread keeps serving other requests in the meantime. Each worker has one
//! connection, so its queries run one at a time; SQLite runs its writes one at a time anyway.

use std::sync::{Arc, Mutex, PoisonError};

use anyhow::anyhow;
use diesel::{connection::SimpleConnection, prelude::*, sqlite::SqliteConnection};

use crate::{Counts, Filter, JOURNAL_MODE, SCHEMA, Todo};

diesel::table! {
    todos (id) {
        id -> Integer,
        title -> Text,
        done -> Bool,
    }
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = todos, check_for_backend(diesel::sqlite::Sqlite))]
struct Row {
    id: i32,
    title: String,
    done: bool,
}

impl From<Row> for Todo {
    fn from(Row { id, title, done }: Row) -> Self {
        Self { id, title, done }
    }
}

/// Opens a connection that waits up to 5 seconds for a lock instead of failing at once, as sqlx's
/// connections do by default.
fn open(path: &str) -> anyhow::Result<SqliteConnection> {
    let mut conn = SqliteConnection::establish(path)?;
    conn.batch_execute("PRAGMA busy_timeout = 5000;")?;
    Ok(conn)
}

pub async fn migrate(path: &str) -> anyhow::Result<()> {
    let mut conn = open(path)?;
    conn.batch_execute(JOURNAL_MODE)?;
    conn.batch_execute(SCHEMA)?;
    Ok(())
}

pub struct Store(Arc<Mutex<SqliteConnection>>);

impl Store {
    pub async fn connect(path: &str) -> anyhow::Result<Self> {
        Ok(Self(Arc::new(Mutex::new(open(path)?))))
    }

    /// Runs `query` on the connection in compio's thread pool.
    async fn run<T, Q>(&self, query: Q) -> anyhow::Result<T>
    where
        T: Send + 'static,
        Q: FnOnce(&mut SqliteConnection) -> QueryResult<T> + Send + 'static,
    {
        let conn = Arc::clone(&self.0);
        let result = monet::rt::runtime::spawn_blocking(move || {
            query(&mut conn.lock().unwrap_or_else(PoisonError::into_inner))
        })
        .await
        .map_err(|_| anyhow!("a database query panicked"))?;
        Ok(result?)
    }

    pub async fn list(&self, filter: Filter) -> anyhow::Result<Vec<Todo>> {
        let rows = self
            .run(move |conn| {
                let query = todos::table
                    .order(todos::id)
                    .select(Row::as_select())
                    .into_boxed();
                let query = match filter {
                    Filter::All => query,
                    Filter::Active => query.filter(todos::done.eq(false)),
                    Filter::Done => query.filter(todos::done.eq(true)),
                };
                query.load(conn)
            })
            .await?;
        Ok(rows.into_iter().map(Todo::from).collect())
    }

    pub async fn counts(&self) -> anyhow::Result<Counts> {
        let (all, done) = self
            .run(|conn| {
                let all: i64 = todos::table.count().get_result(conn)?;
                let done: i64 = todos::table
                    .filter(todos::done.eq(true))
                    .count()
                    .get_result(conn)?;
                Ok((all, done))
            })
            .await?;
        Ok(Counts {
            left: (all - done).try_into()?,
            done: done.try_into()?,
        })
    }

    pub async fn get(&self, id: i32) -> anyhow::Result<Option<Todo>> {
        let row = self
            .run(move |conn| {
                todos::table
                    .find(id)
                    .select(Row::as_select())
                    .first(conn)
                    .optional()
            })
            .await?;
        Ok(row.map(Todo::from))
    }

    pub async fn add(&self, title: String) -> anyhow::Result<()> {
        self.run(move |conn| {
            diesel::insert_into(todos::table)
                .values(todos::title.eq(title))
                .execute(conn)
        })
        .await?;
        Ok(())
    }

    pub async fn toggle(&self, id: i32) -> anyhow::Result<bool> {
        let changed = self
            .run(move |conn| {
                diesel::update(todos::table.find(id))
                    .set(todos::done.eq(diesel::dsl::not(todos::done)))
                    .execute(conn)
            })
            .await?;
        Ok(changed > 0)
    }

    pub async fn rename(&self, id: i32, title: String) -> anyhow::Result<bool> {
        let changed = self
            .run(move |conn| {
                diesel::update(todos::table.find(id))
                    .set(todos::title.eq(title))
                    .execute(conn)
            })
            .await?;
        Ok(changed > 0)
    }

    pub async fn delete(&self, id: i32) -> anyhow::Result<bool> {
        let deleted = self
            .run(move |conn| diesel::delete(todos::table.find(id)).execute(conn))
            .await?;
        Ok(deleted > 0)
    }

    pub async fn clear_completed(&self) -> anyhow::Result<()> {
        self.run(|conn| diesel::delete(todos::table.filter(todos::done.eq(true))).execute(conn))
            .await?;
        Ok(())
    }
}
