// SPDX-License-Identifier: AGPL-3.0-or-later
//! 手动风控规则与设备拦截判定。

use rusqlite::params;

use super::types::timestamp;
use super::{RiskRuleRecord, Store, StoreError};

impl Store {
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
