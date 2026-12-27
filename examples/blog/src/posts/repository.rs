use std::sync::Arc;

use rest_rs::prelude::*;

use super::dto::Post;
use crate::database::Database;

/// Queries are whole string literals: sqlx refuses SQL assembled at run
/// time, which is where injection comes from.
const LIST: &str = "SELECT posts.id, posts.author_id, users.name AS author, posts.title, posts.body
     FROM posts JOIN users ON users.id = posts.author_id
     ORDER BY posts.id DESC LIMIT ? OFFSET ?";
const FIND: &str = "SELECT posts.id, posts.author_id, users.name AS author, posts.title, posts.body
     FROM posts JOIN users ON users.id = posts.author_id
     WHERE posts.id = ?";

/// SQL lives here and nowhere else. It never mentions transactions:
/// `self.db.conn()` is the open transaction's connection when there is one.
#[injectable]
pub struct PostRepository {
    db: Arc<Database>,
}

impl PostRepository {
    pub async fn list(&self, limit: u32, offset: u32) -> Result<Vec<Post>> {
        Ok(sqlx::query_as(LIST)
            .bind(limit)
            .bind(offset)
            .fetch_all(&mut *self.db.conn().await?)
            .await?)
    }

    pub async fn find(&self, id: i64) -> Result<Option<Post>> {
        Ok(sqlx::query_as(FIND)
            .bind(id)
            .fetch_optional(&mut *self.db.conn().await?)
            .await?)
    }

    pub async fn insert(&self, author_id: i64, title: &str, body: &str) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "INSERT INTO posts (author_id, title, body) VALUES (?, ?, ?) RETURNING id",
        )
        .bind(author_id)
        .bind(title)
        .bind(body)
        .fetch_one(&mut *self.db.conn().await?)
        .await?)
    }

    pub async fn update(&self, id: i64, title: &str, body: &str) -> Result<()> {
        sqlx::query("UPDATE posts SET title = ?, body = ? WHERE id = ?")
            .bind(title)
            .bind(body)
            .bind(id)
            .execute(&mut *self.db.conn().await?)
            .await?;
        Ok(())
    }

    pub async fn delete(&self, id: i64) -> Result<()> {
        sqlx::query("DELETE FROM posts WHERE id = ?")
            .bind(id)
            .execute(&mut *self.db.conn().await?)
            .await?;
        Ok(())
    }

    /// Add `change` to the author's post count. Fails if the author is gone.
    pub async fn count_for_author(&self, author_id: i64, change: i64) -> Result<()> {
        let changed = sqlx::query("UPDATE users SET post_count = post_count + ? WHERE id = ?")
            .bind(change)
            .bind(author_id)
            .execute(&mut *self.db.conn().await?)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(Error::unauthorized("this account no longer exists"));
        }
        Ok(())
    }

    pub async fn post_count(&self, author_id: i64) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT post_count FROM users WHERE id = ?")
                .bind(author_id)
                .fetch_one(&mut *self.db.conn().await?)
                .await?,
        )
    }
}
