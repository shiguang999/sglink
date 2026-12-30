// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理台公告的读写与乐观锁版本检查。

use rusqlite::{OptionalExtension, params};

use super::types::timestamp;
use super::{AnnouncementRecord, AnnouncementWriteError, Store, StoreError};

impl Store {
    /// 所有公告，最新在前。
    pub(crate) fn admin_list_announcements(&self) -> Result<Vec<AnnouncementRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, title, body, status, revision, created_at, updated_at, published_at
             FROM announcements ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = statement.query_map([], announcement_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// 按 id 取一条公告。
    pub(crate) fn admin_get_announcement(
        &self,
        id: i64,
    ) -> Result<Option<AnnouncementRecord>, StoreError> {
        self.lock()
            .query_row(
                "SELECT id, title, body, status, revision, created_at, updated_at, published_at
                 FROM announcements WHERE id = ?1",
                [id],
                announcement_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    /// 插入一条新公告（`status` 必须是 `draft` 或 `published`）。
    pub(crate) fn admin_create_announcement(
        &self,
        title: &str,
        body: &str,
        status: &str,
        now: u64,
    ) -> Result<AnnouncementRecord, StoreError> {
        let conn = self.lock();
        let published_at = (status == "published").then_some(now);
        conn.execute(
            "INSERT INTO announcements (title, body, status, revision, created_at, updated_at, published_at)
             VALUES (?1, ?2, ?3, 1, ?4, ?4, ?5)",
            params![
                title,
                body,
                status,
                now as i64,
                published_at.map(|value| value as i64)
            ],
        )?;
        let id = conn.last_insert_rowid();
        conn.query_row(
            "SELECT id, title, body, status, revision, created_at, updated_at, published_at
             FROM announcements WHERE id = ?1",
            [id],
            announcement_from_row,
        )
        .map_err(Into::into)
    }

    /// 当 `expected_revision` 仍匹配时更新公告。成功时
    /// 递增版本号；否则返回 [`AnnouncementWriteError`]。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn admin_update_announcement(
        &self,
        id: i64,
        title: &str,
        body: &str,
        status: &str,
        expected_revision: u64,
        now: u64,
    ) -> Result<AnnouncementRecord, AnnouncementWriteError> {
        let conn = self.lock();
        let current: Option<u64> = conn
            .query_row(
                "SELECT revision FROM announcements WHERE id = ?1",
                [id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .map(timestamp);
        let Some(current_revision) = current else {
            return Err(AnnouncementWriteError::NotFound);
        };
        if current_revision != expected_revision {
            return Err(AnnouncementWriteError::RevisionConflict { current_revision });
        }
        let published_at: Option<i64> = conn.query_row(
            "SELECT CASE WHEN ?2 = 'published' THEN COALESCE(published_at, ?3) ELSE NULL END
             FROM announcements WHERE id = ?1",
            params![id, status, now as i64],
            |row| row.get(0),
        )?;
        let changed = conn.execute(
            "UPDATE announcements
             SET title = ?1, body = ?2, status = ?3, revision = revision + 1,
                 updated_at = ?4, published_at = ?5
             WHERE id = ?6 AND revision = ?7",
            params![
                title,
                body,
                status,
                now as i64,
                published_at,
                id,
                expected_revision as i64
            ],
        )?;
        if changed == 0 {
            // 整个函数期间都持有锁，因此这只是防御性检查。
            return Err(AnnouncementWriteError::RevisionConflict { current_revision });
        }
        conn.query_row(
            "SELECT id, title, body, status, revision, created_at, updated_at, published_at
             FROM announcements WHERE id = ?1",
            [id],
            announcement_from_row,
        )
        .map_err(Into::into)
    }

    /// 当 `expected_revision` 仍匹配时删除公告。
    pub(crate) fn admin_delete_announcement(
        &self,
        id: i64,
        expected_revision: u64,
    ) -> Result<(), AnnouncementWriteError> {
        let conn = self.lock();
        let current: Option<u64> = conn
            .query_row(
                "SELECT revision FROM announcements WHERE id = ?1",
                [id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .map(timestamp);
        let Some(current_revision) = current else {
            return Err(AnnouncementWriteError::NotFound);
        };
        if current_revision != expected_revision {
            return Err(AnnouncementWriteError::RevisionConflict { current_revision });
        }
        conn.execute("DELETE FROM announcements WHERE id = ?1", [id])?;
        Ok(())
    }
}

fn announcement_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AnnouncementRecord> {
    Ok(AnnouncementRecord {
        id: row.get(0)?,
        title: row.get(1)?,
        body: row.get(2)?,
        status: row.get(3)?,
        revision: timestamp(row.get(4)?),
        created_at: timestamp(row.get(5)?),
        updated_at: timestamp(row.get(6)?),
        published_at: row.get::<_, Option<i64>>(7)?.map(timestamp),
    })
}
