// SPDX-License-Identifier: AGPL-3.0-or-later
//! SQLite persistence for accounts, sessions and devices.
//!
//! One [`Store`] wraps a single `rusqlite::Connection` behind a `Mutex`; the
//! server is a single process with modest write volume, so this is simpler
//! than a pool and keeps transactions trivially serialized. All timestamps
//! are Unix seconds. Schema changes are applied with `CREATE TABLE IF NOT
//! EXISTS` on open, which is enough for a fresh v2 database; a real migration
//! mechanism is still a follow-up (see README).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use thiserror::Error;

/// Failure to open, migrate or query the SQLite database.
#[derive(Debug, Error)]
pub enum StoreError {
    /// The parent directory of the database file could not be created.
    #[error("failed to create the database directory {path}: {source}")]
    Directory {
        /// Directory that could not be created.
        path: PathBuf,
        /// Underlying filesystem error.
        #[source]
        source: std::io::Error,
    },
    /// Any other SQLite failure.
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

/// Persistent account row without credentials (safe to serialize/log).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct UserRecord {
    /// Stable numeric user id.
    pub id: i64,
    /// Normalized (lower-case) email address; unique, case-insensitive.
    pub email: String,
    /// Display username as registered; unique, case-insensitive.
    pub username: String,
    /// Unix seconds when the account was created.
    pub created_at: u64,
}

/// Account row plus the password hash, only used by the login handler.
pub(crate) struct LoginUser {
    /// Public account fields.
    pub user: UserRecord,
    /// Argon2 PHC string; never serialize or log this.
    pub password_hash: String,
}

/// Which unique name collided with an existing account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NameConflict {
    /// Email already registered (case-insensitive).
    Email,
    /// Username already registered (case-insensitive).
    Username,
}

/// Error returned by [`Store::create_user`].
#[derive(Debug)]
pub(crate) enum CreateUserError {
    /// Email already registered.
    EmailTaken,
    /// Username already registered.
    UsernameTaken,
    /// Any other storage failure.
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

/// Persistent device row. `online` is not stored: it reflects the in-memory
/// WebSocket directory and is attached by the API layer.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DeviceRecord {
    /// Owner account id.
    pub user_id: i64,
    /// Client-chosen device identifier (unique per user).
    pub device_id: String,
    /// Human-readable device name.
    pub name: String,
    /// Operating system / platform label.
    pub platform: String,
    /// Client application version, if supplied.
    pub app_version: String,
    /// Unix seconds of the first registration.
    pub created_at: u64,
    /// Unix seconds of the last upsert.
    pub updated_at: u64,
    /// Unix seconds of the last registration/update (the device's `last_seen`).
    pub last_seen_at: u64,
}

/// Fields supplied to [`Store::upsert_device`]; absent optional fields keep
/// their previous value on update and default on create.
#[derive(Debug, Clone)]
pub(crate) struct DeviceUpsert {
    /// Client-chosen device identifier.
    pub device_id: String,
    /// New name (`None` keeps the old one; defaults to `device_id` on create).
    pub name: Option<String>,
    /// New platform (`None` keeps the old one; defaults to empty on create).
    pub platform: Option<String>,
    /// New app version (`None` keeps the old one; defaults to empty on create).
    pub app_version: Option<String>,
}

/// Admin view of a user, including how many devices it owns.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AdminUserRecord {
    /// Stable numeric user id.
    pub id: i64,
    /// Normalized email address.
    pub email: String,
    /// Username as registered.
    pub username: String,
    /// Unix seconds when the account was created.
    pub created_at: u64,
    /// Number of devices registered by this user.
    pub device_count: u64,
    /// Number of unexpired sessions for this user.
    pub active_sessions: u64,
}

/// Admin view of a device, including its owner's public account fields.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AdminDeviceRecord {
    /// Device row.
    #[serde(flatten)]
    pub device: DeviceRecord,
    /// Owner email.
    pub email: String,
    /// Owner username.
    pub username: String,
}

/// Aggregate row counts for the admin dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StoreCounts {
    /// Total accounts.
    pub users: u64,
    /// Total registered devices (all users).
    pub devices: u64,
    /// Sessions whose `expires_at` is still in the future.
    pub active_sessions: u64,
}

/// Rows created since a given instant (used for "今日新增" on the overview).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StoreNewCounts {
    /// Accounts created at or after the cutoff.
    pub users: u64,
    /// Devices first registered at or after the cutoff.
    pub devices: u64,
}

/// Admin console announcement row.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnnouncementRecord {
    /// Stable numeric id.
    pub id: i64,
    /// Short title (plain text).
    pub title: String,
    /// Body (plain text).
    pub body: String,
    /// `draft` or `published`.
    pub status: String,
    /// Optimistic-lock revision, incremented on every successful write.
    pub revision: u64,
    /// Unix seconds when the row was created.
    pub created_at: u64,
    /// Unix seconds of the last write.
    pub updated_at: u64,
    /// Unix seconds when it was (last) published; `None` while it is a draft.
    pub published_at: Option<u64>,
}

/// Why an announcement write was rejected.
#[derive(Debug)]
pub(crate) enum AnnouncementWriteError {
    /// The announcement does not exist (anymore).
    NotFound,
    /// Another admin wrote it first; the caller's revision is stale.
    RevisionConflict {
        /// The revision currently stored.
        current_revision: u64,
    },
    /// Any other storage failure.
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

/// One manual risk rule (currently only the `device` scope is enforced).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RiskRuleRecord {
    /// Stable numeric id.
    pub id: i64,
    /// Rule scope (`device`).
    pub scope: String,
    /// Target device id.
    pub target: String,
    /// Operator-supplied reason.
    pub reason: String,
    /// Unix seconds when the rule stops applying; `None` means no expiry.
    pub expires_at: Option<u64>,
    /// Who created the rule (admin username or `bearer`).
    pub created_by: String,
    /// Unix seconds when the rule was last written.
    pub created_at: u64,
}

/// One admin audit row. Never contains passwords, tokens or request bodies.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AuditRecord {
    /// Stable numeric id.
    pub id: i64,
    /// Unix seconds of the action.
    pub ts: u64,
    /// Admin identity (`username` or `bearer`).
    pub admin: String,
    /// Action key such as `announcement.create`.
    pub action: String,
    /// Affected object (device id, announcement id, ...).
    pub target: String,
    /// Free-form details (never secrets).
    pub detail: String,
    /// Optional caller-supplied request reference.
    pub request_ref: Option<String>,
}

/// Admin view of a login session. The token hash is intentionally not exposed.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AdminSessionRecord {
    /// Account the session belongs to.
    pub user_id: i64,
    /// Owner email.
    pub email: String,
    /// Owner username.
    pub username: String,
    /// Unix seconds when the session was created.
    pub created_at: u64,
    /// Unix seconds when the session expires.
    pub expires_at: u64,
    /// Unix seconds of the last use.
    pub last_used_at: u64,
}

/// SQLite-backed store shared by the signaling and admin listeners.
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
    /// Open (creating if necessary) the SQLite database at `path` and apply
    /// the v2 schema. `:memory:` creates an ephemeral database.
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

    /// Look up whether `email` or `username` is already used by an account.
    /// This is an early, friendly check; the unique constraints still guard
    /// against races in [`Store::create_user`].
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

    /// Insert a new account. Returns [`CreateUserError::EmailTaken`] /
    /// [`CreateUserError::UsernameTaken`] when a unique name is already used,
    /// including on a race with a concurrent registration.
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
                // A concurrent insert won the race: re-read to name the loser.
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

    /// Find an account by email or username (both case-insensitive).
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

    /// Store a new session row. Expired sessions are pruned opportunistically
    /// at the same time.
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

    /// Resolve a session token hash to its account when the session exists and
    /// has not expired. Updates `last_used_at` on success.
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

    /// Delete one session (logout). Returns whether a row was removed.
    pub(crate) fn delete_session(&self, token_hash: &str) -> Result<bool, StoreError> {
        let removed = self
            .lock()
            .execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash])?;
        Ok(removed > 0)
    }

    /// Insert or update a device owned by `user_id`. `created_at` is preserved
    /// on update; `updated_at`/`last_seen_at` become `now`. Returns the stored
    /// row and whether it was newly created.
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

    /// All devices owned by `user_id`, most recently seen first.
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

    /// One device owned by `user_id`, or `None` when it does not exist or
    /// belongs to a different account.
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

    /// Aggregate counts for the admin dashboard.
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

    /// All accounts with device and active-session counts, oldest first.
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

    /// All devices across all users, most recently seen first, joined with the
    /// owner's email and username.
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

    /// Rows created at or after `since` (UTC day cutoff for "今日新增").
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

    /// All login sessions (active and expired), most recently used first. Only
    /// public account fields and timestamps are returned; the token hash stays
    /// inside the database.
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

    /// All announcements, newest first.
    pub(crate) fn admin_list_announcements(&self) -> Result<Vec<AnnouncementRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, title, body, status, revision, created_at, updated_at, published_at
             FROM announcements ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = statement.query_map([], announcement_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// One announcement by id.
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

    /// Insert a new announcement (`status` must be `draft` or `published`).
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

    /// Update an announcement when `expected_revision` still matches. Bumps
    /// the revision on success; returns [`AnnouncementWriteError`] otherwise.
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
            // The lock is held for the whole function, so this is defensive.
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

    /// Delete an announcement when `expected_revision` still matches.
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

    /// All manual risk rules, newest first.
    pub(crate) fn admin_list_risk_rules(&self) -> Result<Vec<RiskRuleRecord>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, scope, target, reason, expires_at, created_by, created_at
             FROM risk_rules ORDER BY created_at DESC, id DESC",
        )?;
        let rows = statement.query_map([], risk_rule_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Insert or replace the rule for `(scope, target)`.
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

    /// Remove the rule for `(scope, target)`; returns whether one existed.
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

    /// Whether a device rule currently blocks `device_id`.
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

    /// Append an audit row. `detail`/`request_ref` must never contain secrets.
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

    /// Most recent audit rows, newest first.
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

    /// Delete every device registration row whose `device_id` matches, across
    /// all owners. Used by the device-data cleanup action after the caller has
    /// checked that the device is offline. Returns the number of rows removed.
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

/// Convert a SQLite `INTEGER` timestamp into `u64` (negative values clamp to 0).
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
