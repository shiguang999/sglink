// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理 API 共享常量。

/// 由 `/api/admin/session` 与 `/api/admin/overview` 报告的管理 API 版本。
pub(super) const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// 可接受的公告标题最大长度（字节）。
pub(super) const MAX_ANNOUNCEMENT_TITLE_BYTES: usize = 240;
/// 可接受的公告正文最大长度（字节）。
pub(super) const MAX_ANNOUNCEMENT_BODY_BYTES: usize = 8000;
/// 可接受的风控规则原因最大长度（字节）。
pub(super) const MAX_RISK_REASON_BYTES: usize = 500;
/// 设备数据请求可接受的 `request_ref` 最大长度（字节）。
pub(super) const MAX_REQUEST_REF_BYTES: usize = 128;
/// 概览设备表的默认分页大小。
pub(super) const OVERVIEW_DEVICE_LIMIT: usize = 50;
/// 任何列表分页大小的硬上限。
pub(super) const MAX_PAGE_LIMIT: usize = 200;
/// 可接受的最短手动限制时长：1 分钟。
pub(super) const MIN_RISK_DURATION_SECS: u64 = 60;
/// 可接受的最长手动限制时长：30 天。
pub(super) const MAX_RISK_DURATION_SECS: u64 = 30 * 24 * 60 * 60;
/// 默认手动限制时长：24 小时。
pub(super) const DEFAULT_RISK_DURATION_SECS: u64 = 24 * 60 * 60;
/// 本版本执行的风控范围（只有设备规则会在 `register` 时拦截）。
pub(super) const RISK_SCOPE_DEVICE: &str = "device";
