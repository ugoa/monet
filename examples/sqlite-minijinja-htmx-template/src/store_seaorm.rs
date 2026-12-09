use sea_orm::{
    ActiveValue::Set, ConnectOptions, ConnectionTrait, Database, DatabaseConnection, QueryOrder,
    entity::prelude::*,
};

use crate::{Counts, JOURNAL_MODE, SCHEMA, Todo};

mod todo {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "todos")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub title: String,
        pub done: bool,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

impl From<todo::Model> for Todo {
    fn from(todo::Model { id, title, done }: todo::Model) -> Self {
        Self { id, title, done }
    }
}

/// Options for a pool of up to `max` connections that creates the database file if needed.
fn options(path: &str, max: u32) -> ConnectOptions {
    let mut options = ConnectOptions::new(format!("sqlite://{path}?mode=rwc"));
    options.max_connections(max).sqlx_logging(false);
    options
}

pub async fn migrate(path: &str) -> anyhow::Result<()> {
    let db = Database::connect(options(path, 1)).await?;
    db.execute_unprepared(JOURNAL_MODE).await?;
    db.execute_unprepared(SCHEMA).await?;
    db.close().await?;
    Ok(())
}

pub struct Store(DatabaseConnection);

impl Store {
    pub async fn connect(path: &str) -> anyhow::Result<Self> {
        Ok(Self(Database::connect(options(path, 4)).await?))
    }

    pub async fn list(&self) -> anyhow::Result<Vec<Todo>> {
        let rows = todo::Entity::find()
            .order_by_asc(todo::Column::Id)
            .all(&self.0)
            .await?;
        Ok(rows.into_iter().map(Todo::from).collect())
    }

    pub async fn counts(&self) -> anyhow::Result<Counts> {
        let all = todo::Entity::find().count(&self.0).await?;
        let done = todo::Entity::find()
            .filter(todo::Column::Done.eq(true))
            .count(&self.0)
            .await?;
        Ok(Counts {
            left: all - done,
            done,
        })
    }

    pub async fn get(&self, id: i32) -> anyhow::Result<Option<Todo>> {
        let row = todo::Entity::find_by_id(id).one(&self.0).await?;
        Ok(row.map(Todo::from))
    }

    pub async fn add(&self, title: String) -> anyhow::Result<()> {
        let row = todo::ActiveModel {
            title: Set(title),
            done: Set(false),
            ..Default::default()
        };
        row.insert(&self.0).await?;
        Ok(())
    }

    /// Adds a pending todo for each title in one statement, so either all are stored or none.
    pub async fn add_many(&self, titles: Vec<String>) -> anyhow::Result<()> {
        let rows = titles.into_iter().map(|title| todo::ActiveModel {
            title: Set(title),
            done: Set(false),
            ..Default::default()
        });
        todo::Entity::insert_many(rows).exec(&self.0).await?;
        Ok(())
    }

    pub async fn toggle(&self, id: i32) -> anyhow::Result<bool> {
        let Some(row) = todo::Entity::find_by_id(id).one(&self.0).await? else {
            return Ok(false);
        };
        let done = !row.done;
        let mut row: todo::ActiveModel = row.into();
        row.done = Set(done);
        row.update(&self.0).await?;
        Ok(true)
    }

    pub async fn rename(&self, id: i32, title: String) -> anyhow::Result<bool> {
        let Some(row) = todo::Entity::find_by_id(id).one(&self.0).await? else {
            return Ok(false);
        };
        let mut row: todo::ActiveModel = row.into();
        row.title = Set(title);
        row.update(&self.0).await?;
        Ok(true)
    }

    pub async fn delete(&self, id: i32) -> anyhow::Result<bool> {
        let result = todo::Entity::delete_by_id(id).exec(&self.0).await?;
        Ok(result.rows_affected > 0)
    }

    pub async fn clear_completed(&self) -> anyhow::Result<()> {
        todo::Entity::delete_many()
            .filter(todo::Column::Done.eq(true))
            .exec(&self.0)
            .await?;
        Ok(())
    }
}
