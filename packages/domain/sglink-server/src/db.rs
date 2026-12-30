// SPDX-License-Identifier: AGPL-3.0-or-later
//! 账号、会话与设备的 SQLite 持久化。
//!
//! 一个 [`Store`] 用 `Mutex` 包住单个 `rusqlite::Connection`；
//! 服务端是单进程且写入量不大，因此这比连接池更简单，
//! 也让事务天然串行化。所有时间戳
//! 均为 Unix 秒。打开数据库时用 `CREATE TABLE IF NOT
//! EXISTS` 应用 schema 变更，这对全新的 v2 数据库已经足够；真正的迁移
//! 机制仍是后续工作（见 README）。

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use thiserror::Error;

/// 打开、迁移或查询 SQLite 数据库失败。
#[derive(Debug, Error)]
pub enum StoreError {
    /// 无法创建数据库文件的父目录。
    #[error("failed to create the database directory {path}: {source}")]
    Directory {
        /// 无法创建的目录。
        path: PathBuf,
        /// 底层文件系统错误。
        #[source]
        source: std::io::Error,
    },
    /// 其它 SQLite 失败。
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    email         TEXT NOT NULL COLLATE NOCASE UNIQUE,
    username      TEXT NOT NULL COLLATE NOCASE UNIQUE,
    password_hash TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    token_hash   TEXT PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at   INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_user_id ON sessions(user_id);
CREATE INDEX IF NOT EXISTS sessions_expires_at ON sessions(expires_at);

CREATE TABLE IF NOT EXISTS devices (
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_id    TEXT NOT NULL,
    name         TEXT NOT NULL,
    platform     TEXT NOT NULL,
    app_version  TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, device_id)
);
CREATE INDEX IF NOT EXISTS devices_last_seen_at ON devices(last_seen_at);

CREATE TABLE IF NOT EXISTS announcements (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    title        TEXT NOT NULL,
    body         TEXT NOT NULL,
    status       TEXT NOT NULL CHECK(status IN ('draft', 'published')),
    revision     INTEGER NOT NULL DEFAULT 1,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    published_at INTEGER
);

CREATE TABLE IF NOT EXISTS risk_rules (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    scope      TEXT NOT NULL,
    target     TEXT NOT NULL,
    reason     TEXT NOT NULL DEFAULT '',
    expires_at INTEGER,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (scope, target)
);

CREATE TABLE IF NOT EXISTS admin_audit (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    ts          INTEGER NOT NULL,
    admin       TEXT NOT NULL,
    action      TEXT NOT NULL,
    target      TEXT NOT NULL,
    detail      TEXT NOT NULL DEFAULT '',
    request_ref TEXT
);
CREATE INDEX IF NOT EXISTS admin_audit_ts ON admin_audit(ts);
";

/// 不含凭据的持久化账号行（可安全序列化/记录日志）。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct UserRecord {
    /// 稳定的数字用户 id。
    pub id: i64,
    /// 归一化（小写）的邮箱地址；唯一且大小写不敏感。
    pub email: String,
    /// 注册时的显示用户名；唯一且大小写不敏感。
    pub username: String,
    /// 账号创建时的 Unix 秒时间戳。
    pub created_at: u64,
}

/// 账号行加上密码哈希，仅供登录处理器使用。
pub(crate) struct LoginUser {
    /// 公开的账号字段。
    pub user: UserRecord,
    /// Argon2 PHC 字符串；切勿序列化或记录到日志。
    pub password_hash: String,
}

/// 与现有账号冲突的唯一名称类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NameConflict {
    /// 邮箱已被注册（大小写不敏感）。
    Email,
    /// 用户名已被注册（大小写不敏感）。
    Username,
}

/// [`Store::create_user`] 返回的错误。
#[derive(Debug)]
pub(crate) enum CreateUserError {
    /// 邮箱已被注册。
    EmailTaken,
    /// 用户名已被注册。
    UsernameTaken,
    /// 其它存储失败。
    Store(StoreError),
}

impl From<StoreError> for CreateUserError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for CreateUserError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

/// 持久化的设备行。`online` 不存储：它反映内存中的
/// WebSocket 目录，由 API 层附加。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DeviceRecord {
    /// 所属账号 id。
    pub user_id: i64,
    /// 客户端选择的设备标识符（每个用户内唯一）。
    pub device_id: String,
    /// 人类可读的设备名称。
    pub name: String,
    /// 操作系统 / 平台标签。
    pub platform: String,
    /// 客户端应用版本（如有提供）。
    pub app_version: String,
    /// 首次注册的 Unix 秒时间戳。
    pub created_at: u64,
    /// 最近一次 upsert 的 Unix 秒时间戳。
    pub updated_at: u64,
    /// 最近一次注册/更新的 Unix 秒时间戳（设备的 `last_seen`）。
    pub last_seen_at: u64,
}

/// 传给 [`Store::upsert_device`] 的字段；缺省的可选字段在更新时
/// 保持原值，在创建时使用默认值。
#[derive(Debug, Clone)]
pub(crate) struct DeviceUpsert {
    /// 客户端选择的设备标识符。
    pub device_id: String,
    /// 新名称（`None` 保留旧值；创建时默认为 `device_id`）。
    pub name: Option<String>,
    /// 新平台（`None` 保留旧值；创建时默认为空）。
    pub platform: Option<String>,
    /// 新应用版本（`None` 保留旧值；创建时默认为空）。
    pub app_version: Option<String>,
}

/// 管理台视角的用户，包含其拥有的设备数量。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AdminUserRecord {
    /// 稳定的数字用户 id。
    pub id: i64,
    /// 归一化的邮箱地址。
    pub email: String,
    /// 注册时的用户名。
    pub username: String,
    /// 账号创建时的 Unix 秒时间戳。
    pub created_at: u64,
    /// 该用户注册的设备数量。
    pub device_count: u64,
    /// 该用户未过期会话的数量。
    pub active_sessions: u64,
}

/// 管理台视角的设备，包含其所有者的公开账号字段。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AdminDeviceRecord {
    /// 设备行。
    #[serde(flatten)]
    pub device: DeviceRecord,
    /// 所有者邮箱。
    pub email: String,
    /// 所有者用户名。
    pub username: String,
}

/// 管理台仪表盘的汇总行计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StoreCounts {
    /// 账号总数。
    pub users: u64,
    /// 已注册设备总数（所有用户）。
    pub devices: u64,
    /// `expires_at` 仍在未来的会话数量。
    pub active_sessions: u64,
}

/// 给定时刻之后创建的行（用于概览页的「今日新增」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StoreNewCounts {
    /// 截止时间及之后创建的账号。
    pub users: u64,
    /// 截止时间及之后首次注册的设备。
    pub devices: u64,
}

/// 管理台公告行。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnnouncementRecord {
    /// 稳定的数字 id。
    pub id: i64,
    /// 短标题（纯文本）。
    pub title: String,
    /// 正文（纯文本）。
    pub body: String,
    /// `draft` 或 `published`。
    pub status: String,
    /// 乐观锁版本号，每次成功写入时递增。
    pub revision: u64,
    /// 该行创建时的 Unix 秒时间戳。
    pub created_at: u64,
    /// 最近一次写入的 Unix 秒时间戳。
    pub updated_at: u64,
    /// （最近一次）发布时的 Unix 秒时间戳；草稿状态下为 `None`。
    pub published_at: Option<u64>,
}

/// 公告写入被拒绝的原因。
#[derive(Debug)]
pub(crate) enum AnnouncementWriteError {
    /// 公告（已）不存在。
    NotFound,
    /// 另一位管理员先写入了；调用方的版本号已过期。
    RevisionConflict {
        /// 当前存储的版本号。
        current_revision: u64,
    },
    /// 其它存储失败。
    Store(StoreError),
}

impl From<StoreError> for AnnouncementWriteError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for AnnouncementWriteError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

/// 一条手动风控规则（目前只执行 `device` 范围）。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RiskRuleRecord {
    /// 稳定的数字 id。
    pub id: i64,
    /// 规则范围（`device`）。
    pub scope: String,
    /// 目标设备 id。
    pub target: String,
    /// 操作员提供的原因。
    pub reason: String,
    /// 规则失效的 Unix 秒时间戳；`None` 表示不过期。
    pub expires_at: Option<u64>,
    /// 规则的创建者（管理员用户名或 `bearer`）。
    pub created_by: String,
    /// 规则最近一次写入的 Unix 秒时间戳。
    pub created_at: u64,
}

/// 一条管理审计记录。绝不包含密码、token 或请求体。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AuditRecord {
    /// 稳定的数字 id。
    pub id: i64,
    /// 操作发生的 Unix 秒时间戳。
    pub ts: u64,
    /// 管理员身份（`username` 或 `bearer`）。
    pub admin: String,
    /// 操作键，例如 `announcement.create`。
    pub action: String,
    /// 受影响对象（设备 id、公告 id 等）。
    pub target: String,
    /// 自由格式的详情（绝不含机密）。
    pub detail: String,
    /// 可选的、由调用方提供的请求引用。
    pub request_ref: Option<String>,
}

/// 管理台视角的登录会话。刻意不暴露 token 哈希。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AdminSessionRecord {
    /// 会话所属的账号。
    pub user_id: i64,
    /// 所有者邮箱。
    pub email: String,
    /// 所有者用户名。
    pub username: String,
    /// 会话创建时的 Unix 秒时间戳。
    pub created_at: u64,
    /// 会话过期的 Unix 秒时间戳。
    pub expires_at: u64,
    /// 最近一次使用的 Unix 秒时间戳。
    pub last_used_at: u64,
}

/// 由信令监听与管理监听共享的 SQLite 存储。
pub(crate) struct Store {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl fmt::Debug for Store {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Store")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// 打开（必要时创建）位于 `path` 的 SQLite 数据库并应用
    /// v2 schema。`:memory:` 会创建临时数据库。
    pub(crate) fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|source| StoreError::Directory {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
        })
    }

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

    /// 插入或更新属于 `user_id` 的设备。更新时保留 `created_at`；
    /// `updated_at`/`last_seen_at` 设为 `now`。返回存储后的
    /// 行以及是否为新创建。
    pub(crate) fn upsert_device(
        &self,
        user_id: i64,
        update: &DeviceUpsert,
        now: u64,
    ) -> Result<(DeviceRecord, bool), StoreError> {
        let mut guard = self.lock();
        let tx = guard.transaction()?;
        let existing: Option<(String, String, String, i64)> = tx
            .query_row(
                "SELECT name, platform, app_version, created_at FROM devices
                 WHERE user_id = ?1 AND device_id = ?2",
                params![user_id, update.device_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let (record, created) = if let Some((name, platform, app_version, created_at)) = existing {
            let name = update.name.clone().unwrap_or(name);
            let platform = update.platform.clone().unwrap_or(platform);
            let app_version = update.app_version.clone().unwrap_or(app_version);
            tx.execute(
                "UPDATE devices SET name = ?1, platform = ?2, app_version = ?3,
                        updated_at = ?4, last_seen_at = ?4
                 WHERE user_id = ?5 AND device_id = ?6",
                params![
                    name,
                    platform,
                    app_version,
                    now as i64,
                    user_id,
                    update.device_id.as_str()
                ],
            )?;
            (
                DeviceRecord {
                    user_id,
                    device_id: update.device_id.clone(),
                    name,
                    platform,
                    app_version,
                    created_at: timestamp(created_at),
                    updated_at: now,
                    last_seen_at: now,
                },
                false,
            )
        } else {
            let name = update
                .name
                .clone()
                .unwrap_or_else(|| update.device_id.clone());
            let platform = update.platform.clone().unwrap_or_default();
            let app_version = update.app_version.clone().unwrap_or_default();
            tx.execute(
                "INSERT INTO devices (user_id, device_id, name, platform, app_version,
                                      created_at, updated_at, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6)",
                params![
                    user_id,
                    update.device_id.as_str(),
                    name,
                    platform,
                    app_version,
                    now as i64
                ],
            )?;
            (
                DeviceRecord {
                    user_id,
                    device_id: update.device_id.clone(),
                    name,
                    platform,
                    app_version,
                    created_at: now,
                    updated_at: now,
                    last_seen_at: now,
                },
                true,
            )
        };
        tx.commit()?;
        Ok((record, created))
    }

    /// `user_id` 拥有的所有设备，按最近出现时间排序。
    pub(crate) fn list_devices(&self, user_id: i64) -> Result<Vec<DeviceRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT user_id, device_id, name, platform, app_version,
                    created_at, updated_at, last_seen_at
             FROM devices WHERE user_id = ?1
             ORDER BY last_seen_at DESC, device_id ASC",
        )?;
        let rows = statement.query_map([user_id], device_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// `user_id` 拥有的单个设备；不存在或属于
    /// 其它账号时返回 `None`。
    pub(crate) fn get_device(
        &self,
        user_id: i64,
        device_id: &str,
    ) -> Result<Option<DeviceRecord>, StoreError> {
        self.lock()
            .query_row(
                "SELECT user_id, device_id, name, platform, app_version,
                        created_at, updated_at, last_seen_at
                 FROM devices WHERE user_id = ?1 AND device_id = ?2",
                params![user_id, device_id],
                device_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    /// 管理台仪表盘的汇总计数。
    pub(crate) fn counts(&self, now: u64) -> Result<StoreCounts, StoreError> {
        let conn = self.lock();
        let users = count(&conn, "SELECT COUNT(*) FROM users")?;
        let devices = count(&conn, "SELECT COUNT(*) FROM devices")?;
        let active_sessions = conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE expires_at > ?1",
            [now as i64],
            |row| row.get::<_, i64>(0),
        )?;
        Ok(StoreCounts {
            users,
            devices,
            active_sessions: timestamp(active_sessions),
        })
    }

    /// 所有账号及其设备数、活跃会话数，按创建时间从旧到新。
    pub(crate) fn admin_list_users(&self, now: u64) -> Result<Vec<AdminUserRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT u.id, u.email, u.username, u.created_at,
                    (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id),
                    (SELECT COUNT(*) FROM sessions s
                     WHERE s.user_id = u.id AND s.expires_at > ?1)
             FROM users u ORDER BY u.id ASC",
        )?;
        let rows = statement.query_map([now as i64], |row| {
            Ok(AdminUserRecord {
                id: row.get(0)?,
                email: row.get(1)?,
                username: row.get(2)?,
                created_at: timestamp(row.get(3)?),
                device_count: timestamp(row.get(4)?),
                active_sessions: timestamp(row.get(5)?),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// 所有用户的全部设备，按最近出现时间排序，并连接所有者的
    /// 邮箱和用户名。
    pub(crate) fn admin_list_devices(&self) -> Result<Vec<AdminDeviceRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT d.user_id, d.device_id, d.name, d.platform, d.app_version,
                    d.created_at, d.updated_at, d.last_seen_at, u.email, u.username
             FROM devices d JOIN users u ON u.id = d.user_id
             ORDER BY d.last_seen_at DESC, d.device_id ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(AdminDeviceRecord {
                device: device_from_row(row)?,
                email: row.get(8)?,
                username: row.get(9)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// 在 `since` 及之后创建的行（「今日新增」的 UTC 日截止点）。
    pub(crate) fn counts_since(&self, since: u64) -> Result<StoreNewCounts, StoreError> {
        let conn = self.lock();
        let users = conn.query_row(
            "SELECT COUNT(*) FROM users WHERE created_at >= ?1",
            [since as i64],
            |row| row.get::<_, i64>(0),
        )?;
        let devices = conn.query_row(
            "SELECT COUNT(*) FROM devices WHERE created_at >= ?1",
            [since as i64],
            |row| row.get::<_, i64>(0),
        )?;
        Ok(StoreNewCounts {
            users: timestamp(users),
            devices: timestamp(devices),
        })
    }

    /// 所有登录会话（活跃与过期），按最近使用时间排序。只返回
    /// 公开的账号字段与时间戳；token 哈希仍留在
    /// 数据库内。
    pub(crate) fn admin_list_sessions(&self) -> Result<Vec<AdminSessionRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT s.user_id, u.email, u.username, s.created_at, s.expires_at, s.last_used_at
             FROM sessions s JOIN users u ON u.id = s.user_id
             ORDER BY s.last_used_at DESC, u.id ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(AdminSessionRecord {
                user_id: row.get(0)?,
                email: row.get(1)?,
                username: row.get(2)?,
                created_at: timestamp(row.get(3)?),
                expires_at: timestamp(row.get(4)?),
                last_used_at: timestamp(row.get(5)?),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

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

    /// 所有手动风控规则，最新在前。
    pub(crate) fn admin_list_risk_rules(&self) -> Result<Vec<RiskRuleRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, scope, target, reason, expires_at, created_by, created_at
             FROM risk_rules ORDER BY created_at DESC, id DESC",
        )?;
        let rows = statement.query_map([], risk_rule_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// 为 `(scope, target)` 插入或替换规则。
    pub(crate) fn admin_upsert_risk_rule(
        &self,
        scope: &str,
        target: &str,
        reason: &str,
        expires_at: Option<u64>,
        created_by: &str,
        now: u64,
    ) -> Result<RiskRuleRecord, StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO risk_rules (scope, target, reason, expires_at, created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(scope, target) DO UPDATE SET
                 reason = excluded.reason,
                 expires_at = excluded.expires_at,
                 created_by = excluded.created_by,
                 created_at = excluded.created_at",
            params![
                scope,
                target,
                reason,
                expires_at.map(|value| value as i64),
                created_by,
                now as i64
            ],
        )?;
        conn.query_row(
            "SELECT id, scope, target, reason, expires_at, created_by, created_at
             FROM risk_rules WHERE scope = ?1 AND target = ?2",
            params![scope, target],
            risk_rule_from_row,
        )
        .map_err(Into::into)
    }

    /// 删除 `(scope, target)` 的规则；返回此前是否存在。
    pub(crate) fn admin_delete_risk_rule(
        &self,
        scope: &str,
        target: &str,
    ) -> Result<bool, StoreError> {
        let removed = self.lock().execute(
            "DELETE FROM risk_rules WHERE scope = ?1 AND target = ?2",
            params![scope, target],
        )?;
        Ok(removed > 0)
    }

    /// 设备规则当前是否阻止 `device_id`。
    pub(crate) fn device_is_restricted(
        &self,
        device_id: &str,
        now: u64,
    ) -> Result<bool, StoreError> {
        Ok(self.lock().query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM risk_rules
                 WHERE scope = 'device' AND target = ?1
                   AND (expires_at IS NULL OR expires_at > ?2)
             )",
            params![device_id, now as i64],
            |row| row.get::<_, bool>(0),
        )?)
    }

    /// 追加一条审计记录。`detail`/`request_ref` 绝不能包含机密。
    pub(crate) fn admin_audit(
        &self,
        now: u64,
        admin: &str,
        action: &str,
        target: &str,
        detail: &str,
        request_ref: Option<&str>,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO admin_audit (ts, admin, action, target, detail, request_ref)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                now as i64,
                admin,
                action,
                target,
                detail,
                request_ref.filter(|value| !value.is_empty())
            ],
        )?;
        Ok(())
    }

    /// 最近的审计记录，最新在前。
    pub(crate) fn admin_list_audit(&self, limit: usize) -> Result<Vec<AuditRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, ts, admin, action, target, detail, request_ref
             FROM admin_audit ORDER BY ts DESC, id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit as i64], |row| {
            Ok(AuditRecord {
                id: row.get(0)?,
                ts: timestamp(row.get(1)?),
                admin: row.get(2)?,
                action: row.get(3)?,
                target: row.get(4)?,
                detail: row.get(5)?,
                request_ref: row.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// 删除所有所有者下 `device_id` 匹配的每个设备注册行。
    /// 供设备数据清理操作在调用方确认设备离线后使用。
    /// 返回删除的行数。
    pub(crate) fn admin_delete_devices_by_device_id(
        &self,
        device_id: &str,
    ) -> Result<u64, StoreError> {
        let removed = self
            .lock()
            .execute("DELETE FROM devices WHERE device_id = ?1", [device_id])?;
        Ok(timestamp(removed as i64))
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn exists(conn: &Connection, sql: &str, value: &str) -> rusqlite::Result<bool> {
    conn.query_row(sql, [value], |row| row.get::<_, bool>(0))
}

fn count(conn: &Connection, sql: &str) -> rusqlite::Result<u64> {
    conn.query_row(sql, [], |row| row.get::<_, i64>(0))
        .map(timestamp)
}

fn device_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRecord> {
    Ok(DeviceRecord {
        user_id: row.get(0)?,
        device_id: row.get(1)?,
        name: row.get(2)?,
        platform: row.get(3)?,
        app_version: row.get(4)?,
        created_at: timestamp(row.get(5)?),
        updated_at: timestamp(row.get(6)?),
        last_seen_at: timestamp(row.get(7)?),
    })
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

fn risk_rule_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RiskRuleRecord> {
    Ok(RiskRuleRecord {
        id: row.get(0)?,
        scope: row.get(1)?,
        target: row.get(2)?,
        reason: row.get(3)?,
        expires_at: row.get::<_, Option<i64>>(4)?.map(timestamp),
        created_by: row.get(5)?,
        created_at: timestamp(row.get(6)?),
    })
}

/// 把 SQLite 的 `INTEGER` 时间戳转成 `u64`（负值钳制为 0）。
fn timestamp(value: i64) -> u64 {
    value.max(0) as u64
}

fn is_constraint_violation(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == rusqlite::ErrorCode::ConstraintViolation
    )
}
