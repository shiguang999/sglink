// SPDX-License-Identifier: AGPL-3.0-or-later
//! 设备注册行（用户视角）。

use rusqlite::{OptionalExtension, params};

use super::types::timestamp;
use super::{DeviceRecord, DeviceUpsert, Store, StoreError};

impl Store {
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
}

pub(super) fn device_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRecord> {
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
