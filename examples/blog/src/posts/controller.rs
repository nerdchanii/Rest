use std::sync::Arc;

use rest_rs::prelude::*;

use super::dto::{Page, Post, PostInput};
use super::service::PostService;
use crate::auth::{CurrentUser, Tokens};

/// Reading is public; writing needs a token.
#[injectable]
pub struct PostController {
    posts: Arc<PostService>,
    tokens: Arc<Tokens>,
}

#[controller("/posts")]
impl PostController {
    /// Newest first.
    #[get]
    async fn list(&self, #[query(validate)] page: Page) -> Result<Json<Vec<Post>>> {
        Ok(Json(self.posts.list(page).await?))
    }

    #[get("/{id}")]
    async fn find(&self, #[param] id: i64) -> Result<Json<Post>> {
        Ok(Json(self.posts.find(id).await?))
    }

    #[post]
    #[status(201)]
    async fn create(
        &self,
        #[from(self.tokens)] author: CurrentUser,
        #[body(validate)] input: PostInput,
    ) -> Result<Json<Post>> {
        Ok(Json(self.posts.create(&author, input).await?))
    }

    #[put("/{id}")]
    async fn update(
        &self,
        #[from(self.tokens)] author: CurrentUser,
        #[param] id: i64,
        #[body(validate)] input: PostInput,
    ) -> Result<Json<Post>> {
        Ok(Json(self.posts.update(&author, id, input).await?))
    }

    #[delete("/{id}")]
    async fn delete(
        &self,
        #[from(self.tokens)] author: CurrentUser,
        #[param] id: i64,
    ) -> Result<()> {
        self.posts.delete(&author, id).await
    }
}
