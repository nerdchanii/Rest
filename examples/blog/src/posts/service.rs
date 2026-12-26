use std::sync::Arc;

use rest_rs::prelude::*;
use rest_rs::transactional;

use super::dto::{Page, Post, PostInput};
use super::repository::PostRepository;
use crate::auth::CurrentUser;
use crate::config::AppConfig;
use crate::database::Database;

/// The rules: who may change what, and what must change together.
#[injectable]
pub struct PostService {
    db: Arc<Database>,
    posts: Arc<PostRepository>,
    config: Arc<AppConfig>,
}

impl PostService {
    pub async fn list(&self, page: Page) -> Result<Vec<Post>> {
        self.posts
            .list(page.per_page, (page.page - 1).saturating_mul(page.per_page))
            .await
    }

    pub async fn find(&self, id: i64) -> Result<Post> {
        self.posts
            .find(id)
            .await?
            .ok_or_else(|| Error::not_found(format!("no post {id}")))
    }

    /// The post and its author's count change together or not at all:
    /// when the limit check at the end fails, the insert and the count
    /// before it are rolled back.
    #[transactional(self.db)]
    pub async fn create(&self, author: &CurrentUser, input: PostInput) -> Result<Post> {
        self.posts.count_for_author(author.id, 1).await?;
        let id = self
            .posts
            .insert(author.id, &input.title, &input.body)
            .await?;
        let limit = self.config.max_posts_per_author;
        if self.posts.post_count(author.id).await? > limit {
            return Err(Error::conflict(format!(
                "an author may have at most {limit} posts"
            )));
        }
        self.find(id).await
    }

    #[transactional(self.db)]
    pub async fn update(&self, author: &CurrentUser, id: i64, input: PostInput) -> Result<Post> {
        self.owned_by(author, id).await?;
        self.posts.update(id, &input.title, &input.body).await?;
        self.find(id).await
    }

    #[transactional(self.db)]
    pub async fn delete(&self, author: &CurrentUser, id: i64) -> Result<()> {
        self.owned_by(author, id).await?;
        self.posts.delete(id).await?;
        self.posts.count_for_author(author.id, -1).await
    }

    /// `404` for a missing post, `403` for someone else's.
    async fn owned_by(&self, author: &CurrentUser, id: i64) -> Result<Post> {
        let post = self.find(id).await?;
        if post.author_id != author.id {
            return Err(Error::forbidden("only the author may change a post"));
        }
        Ok(post)
    }
}
