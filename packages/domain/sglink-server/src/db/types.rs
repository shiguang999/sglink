// SPDX-License-Identifier: AGPL-3.0-or-later
//! 数据库记录、错误类型与共享的时间戳转换。

use std::path::PathBuf;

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

/// 把 SQLite 的 `INTEGER` 时间戳转成 `u64`（负值钳制为 0）。
pub(super) fn timestamp(value: i64) -> u64 {
    value.max(0) as u64
}
