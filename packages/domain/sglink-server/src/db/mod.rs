// SPDX-License-Identifier: AGPL-3.0-or-later
//! 账号、会话与设备的 SQLite 持久化。
//!
//! 一个 [`Store`] 用 `Mutex` 包住单个 `rusqlite::Connection`；
//! 服务端是单进程且写入量不大，因此这比连接池更简单，
//! 也让事务天然串行化。所有时间戳
//! 均为 Unix 秒。打开数据库时用 `CREATE TABLE IF NOT
//! EXISTS` 应用 schema 变更，这对全新的 v2 数据库已经足够；真正的迁移
//! 机制仍是后续工作（见 README）。
//!
//! 目录结构：
//! * `schema` —— v2 SQLite schema 与建表入口；
//! * `store` —— [`Store`] 本体（连接守卫、路径与打开数据库）；
//! * `types` —— 数据库记录、错误类型与共享的时间戳转换；
//! * `users` —— 账号、会话与登录查找；
//! * `devices` —— 设备注册行；
//! * `admin` —— 管理台统计、用户/设备/会话目录与审计；
//! * `announcements` / `risk` —— 公告与手动风控规则。

mod admin;
mod announcements;
mod devices;
mod risk;
mod schema;
mod store;
mod types;
mod users;

pub use types::StoreError;

pub(crate) use store::Store;
pub(crate) use types::{
    AdminDeviceRecord, AdminSessionRecord, AdminUserRecord, AnnouncementRecord,
    AnnouncementWriteError, AuditRecord, CreateUserError, DeviceRecord, DeviceUpsert, LoginUser,
    NameConflict, RiskRuleRecord, StoreCounts, StoreNewCounts, UserRecord,
};
