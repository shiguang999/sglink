// SPDX-License-Identifier: AGPL-3.0-or-later
//! 账号、登录会话与登录查找。

use rusqlite::{Connection, OptionalExtension, params};

use super::types::timestamp;
use super::{CreateUserError, LoginUser, NameConflict, Store, StoreError, UserRecord};

impl Store {
    /// 查询 `email` 或 `username` 是否已被账号使用。
    /// 这只是提前的友好检查；[`Store::create_user`] 中的唯一约束
    /// 仍会防范竞态。
    pub(crate) fn user_conflict(
        &self,
        email: &str,
        username: &str,
    ) -> Result<Option<NameConflict>, StoreError> {
        let conn = self.lock();
        if exists(
            &conn,
            "SELECT EXISTS(SELECT 1 FROM users WHERE email = ?1)",
            email,
        )? {
            return Ok(Some(NameConflict::Email));
        }
        if exists(
            &conn,
            "SELECT EXISTS(SELECT 1 FROM users WHERE username = ?1)",
            username,
        )? {
            return Ok(Some(NameConflict::Username));
        }
        Ok(None)
    }

    /// 插入新账号。当某个唯一名称已被使用时，返回 [`CreateUserError::EmailTaken`] /
    /// [`CreateUserError::UsernameTaken`]，包括与并发注册
    /// 发生竞态的情况。
    pub(crate) fn create_user(
        &self,
        email: &str,
        username: &str,
        password_hash: &str,
        now: u64,
    ) -> Result<UserRecord, CreateUserError> {
        let conn = self.lock();
        if exists(
            &conn,
            "SELECT EXISTS(SELECT 1 FROM users WHERE email = ?1)",
            email,
        )? {
            return Err(CreateUserError::EmailTaken);
        }
        if exists(
            &conn,
            "SELECT EXISTS(SELECT 1 FROM users WHERE username = ?1)",
            username,
        )? {
            return Err(CreateUserError::UsernameTaken);
        }
        let inserted = conn.execute(
            "INSERT INTO users (email, username, password_hash, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![email, username, password_hash, now as i64],
        );
        if let Err(error) = inserted {
            if is_constraint_violation(&error) {
                // 并发插入赢得了竞态：重新读取以判断是哪一项冲突。
                if exists(
                    &conn,
                    "SELECT EXISTS(SELECT 1 FROM users WHERE email = ?1)",
                    email,
                )? {
                    return Err(CreateUserError::EmailTaken);
                }
                return Err(CreateUserError::UsernameTaken);
            }
            return Err(CreateUserError::Store(error.into()));
        }
        Ok(UserRecord {
            id: conn.last_insert_rowid(),
            email: email.to_string(),
            username: username.to_string(),
            created_at: now,
        })
    }

    /// 按邮箱或用户名查找账号（均大小写不敏感）。
    pub(crate) fn find_login_user(
        &self,
        identifier: &str,
    ) -> Result<Option<LoginUser>, StoreError> {
        self.lock()
            .query_row(
                "SELECT id, email, username, created_at, password_hash
                 FROM users WHERE email = ?1 OR username = ?1 LIMIT 1",
                [identifier],
                |row| {
                    Ok(LoginUser {
                        user: UserRecord {
                            id: row.get(0)?,
                            email: row.get(1)?,
                            username: row.get(2)?,
                            created_at: timestamp(row.get(3)?),
                        },
                        password_hash: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// 存储一条新的会话行。同时会顺带清理
    /// 已过期的会话。
    pub(crate) fn create_session(
        &self,
        token_hash: &str,
        user_id: i64,
        now: u64,
        expires_at: u64,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now as i64])?;
        conn.execute(
            "INSERT INTO sessions (token_hash, user_id, created_at, expires_at, last_used_at)
             VALUES (?1, ?2, ?3, ?4, ?3)",
            params![token_hash, user_id, now as i64, expires_at as i64],
        )?;
        Ok(())
    }

    /// 当会话存在且未过期时，将会话 token 哈希解析为其账号。
    /// 成功时更新 `last_used_at`。
    pub(crate) fn session_user(
        &self,
        token_hash: &str,
        now: u64,
    ) -> Result<Option<UserRecord>, StoreError> {
        let conn = self.lock();
        let record = conn
            .query_row(
                "SELECT u.id, u.email, u.username, u.created_at
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2",
                params![token_hash, now as i64],
                |row| {
                    Ok(UserRecord {
                        id: row.get(0)?,
                        email: row.get(1)?,
                        username: row.get(2)?,
                        created_at: timestamp(row.get(3)?),
                    })
                },
            )
            .optional()?;
        if record.is_some() {
            conn.execute(
                "UPDATE sessions SET last_used_at = ?1 WHERE token_hash = ?2",
                params![now as i64, token_hash],
            )?;
        }
        Ok(record)
    }

    /// 删除一个会话（登出）。返回是否删除了行。
    pub(crate) fn delete_session(&self, token_hash: &str) -> Result<bool, StoreError> {
        let removed = self
            .lock()
            .execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash])?;
        Ok(removed > 0)
    }
}

fn exists(conn: &Connection, sql: &str, value: &str) -> rusqlite::Result<bool> {
    conn.query_row(sql, [value], |row| row.get::<_, bool>(0))
}

fn is_constraint_violation(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == rusqlite::ErrorCode::ConstraintViolation
    )
}
