//! Files that belong to work items.

use super::{Store, all, found, name_taken, projects::touch};
use crate::{
    db::{self, Row},
    error::{ApiError, ApiResult},
    values,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

/// Files of one work item.
pub const MAX_ATTACHMENTS: i64 = 20;

#[derive(Debug, Clone, Serialize)]
pub struct Attachment {
    pub id: Uuid,
    pub name: String,
    pub bytes: i64,
    /// None when the account was deleted.
    pub author: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl Attachment {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            bytes: row.get("size_bytes")?,
            author: row.get("author")?,
            created_at: row.get("created_at")?,
        })
    }
}

impl Store {
    /// The oldest first, without their contents.
    pub async fn attachments(&self, board: Uuid, number: i64) -> Result<Vec<Attachment>> {
        const SQL: &str = "SELECT f.id, f.name, f.size_bytes, u.name AS author, f.created_at
                           FROM work_item_attachments f LEFT JOIN users u ON u.id = f.author_id
                           WHERE f.board_id = $1 AND f.item_number = $2 ORDER BY f.created_at, f.id";
        all(self.db.query(SQL, values![board, number]).await?, Attachment::read)
    }

    /// The name and the content. The board is asked for, too, because it decides who may read it.
    pub async fn attachment(&self, board: Uuid, number: i64, id: Uuid) -> Result<Option<(String, Vec<u8>)>> {
        const SQL: &str = "SELECT name, content FROM work_item_attachments
                           WHERE board_id = $1 AND item_number = $2 AND id = $3";
        let row = self.db.query_one(SQL, values![board, number, id]).await?;
        Ok(row
            .map(|row| {
                // To Oracle an empty file is NULL.
                let content: Option<Vec<u8>> = row.get("content")?;
                db::Result::Ok((row.get("name")?, content.unwrap_or_default()))
            })
            .transpose()?)
    }

    pub async fn add_attachment(
        &self,
        board: Uuid,
        number: i64,
        author: Uuid,
        name: &str,
        content: Vec<u8>,
    ) -> ApiResult<Uuid> {
        const COUNT: &str = "SELECT count(*) AS files FROM work_item_attachments
                             WHERE board_id = $1 AND item_number = $2";
        const ITEM: &str = "SELECT item_number FROM work_items WHERE board_id = $1 AND item_number = $2";
        const INSERT: &str = "INSERT INTO work_item_attachments
                                  (id, board_id, item_number, author_id, name, size_bytes, content)
                              VALUES ($1, $2, $3, $4, $5, $6, $7)";
        let mut transaction = self.db.begin().await?;
        // It also locks the board, so that the count is right.
        touch(&mut transaction, board).await?;
        transaction.query_one(ITEM, values![board, number]).await?.ok_or(ApiError::NotFound)?;
        let row = transaction.query_one(COUNT, values![board, number]).await?;
        let files: i64 = row.map(|row| row.get("files")).transpose()?.unwrap_or_default();
        if files >= MAX_ATTACHMENTS {
            return Err(ApiError::invalid(
                "name",
                format!("At most {MAX_ATTACHMENTS} files at a work item."),
            ));
        }
        let id = Uuid::new_v4();
        let size = content.len() as i64;
        let values = values![id, board, number, author, name, size, content];
        transaction.execute(INSERT, values).await.map_err(name_taken)?;
        self.commit(transaction).await?;
        Ok(id)
    }

    pub async fn delete_attachment(&self, board: Uuid, number: i64, id: Uuid) -> ApiResult<()> {
        const SQL: &str =
            "DELETE FROM work_item_attachments WHERE board_id = $1 AND item_number = $2 AND id = $3";
        let mut transaction = self.db.begin().await?;
        touch(&mut transaction, board).await?;
        found(transaction.execute(SQL, values![board, number, id]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }
}
