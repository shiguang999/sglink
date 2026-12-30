// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理台统计、用户/设备/会话目录、审计与设备数据清理。

use rusqlite::{Connection, params};

use super::devices::device_from_row;
use super::types::timestamp;
use super::{
    AdminDeviceRecord, AdminSessionRecord, AdminUserRecord, AuditRecord, Store, StoreCounts,
    StoreError, StoreNewCounts,
};

impl Store {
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
}

fn count(conn: &Connection, sql: &str) -> rusqlite::Result<u64> {
    conn.query_row(sql, [], |row| row.get::<_, i64>(0))
        .map(timestamp)
}
