// SPDX-License-Identifier: AGPL-3.0-or-later
//! 在 9588 监听上提供的管理控制台 API。
//!
//! 接受两种凭据：
//!
//! * **Bearer token** —— `Authorization: Bearer <SGLINK_ADMIN_TOKEN>` 或
//!   `X-Admin-Token: <token>`；供脚本/CI 使用，永远不需要 CSRF。
//! * **Cookie 会话** —— 控制台使用账号/密码登录
//!   `SGLINK_ADMIN_USERNAME`/`SGLINK_ADMIN_PASSWORD` (`POST /api/admin/login`)
//!   并收到不透明的 `sglink_admin_session` Cookie（HttpOnly、
//!   SameSite=Strict）。每个通过 Cookie 认证的写请求还需要
//!   `Content-Type: application/json` 以及该会话的 `X-SGLINK-CSRF` token
//!   （来自 `GET /api/admin/session` 或 `/api/admin/data-session`）。
//!
//! 当既没有配置 token 也没有配置用户名/密码时，所有
//! `/api/admin/*` 路由都会返回 `503 admin_disabled`。缺失或无效的
//! 凭据返回 `401 admin_unauthorized`（带 Bearer 挑战）。
//! 公共页面外壳不含数据，由 `pages.rs` 提供。
//!
//! 目录结构：
//! * `routes` —— 路由表；
//! * `auth` —— 认证、CSRF 与登录/会话端点；
//! * `overview` / `resources` / `settings` —— 只读视图；
//! * `accounts` / `devices` —— 用户、设备与会话目录；
//! * `announcements` / `risk` / `device_data` / `audit` —— 公告、风控、设备数据与审计；
//! * `query` / `constants` —— 查询串与分页辅助、共享常量。
//! * `web/` —— 控制台静态资源（由 `pages.rs` 以 `include_str!` 嵌入）。

mod accounts;
mod announcements;
mod audit;
mod auth;
mod constants;
mod device_data;
mod devices;
mod overview;
mod query;
mod resources;
mod risk;
mod routes;
mod settings;

pub(crate) use routes::routes;
