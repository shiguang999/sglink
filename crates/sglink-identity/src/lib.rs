// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 设备身份层（PRD FR-1.1、FR-6.3）。
//!
//! # 身份是什么
//!
//! 每台设备有一对 **Ed25519 长期密钥**。公钥就是设备 ID（32 字节，用 z-base-32
//! 显示为 52 字符）。这个设计直接复用 NectarLink：设备 ID 与 iroh 的 endpoint ID
//! 同构，因此网络层与身份层天然一致，不需要额外的「ID ↔ 公钥」映射表。
//!
//! # 私钥怎么存
//!
//! * **Windows**：DPAPI（`CryptProtectData`）以当前用户为范围加密后落盘。别的用户
//!   读到文件也解不开；不需要用户记密码。
//! * **其它平台**：先实现文件 + 权限位（0600），并在文档里标注后续接 Keychain /
//!   libsecret。**不假装安全**：未实现就是未实现。
//!
//! # 为什么不用「口令派生私钥」
//!
//! 口令派生意味着用户每次启动都要输入，与 PRD「常驻、随时可被连」冲突；且口令
//! 弱则可离线爆破。DPAPI 用操作系统的登录凭据做密钥，安全性与易用性都更好。

pub mod identity;
pub mod store;

pub use identity::{DeviceId, Identity, IdentityError};
pub use store::{IdentityStore, StoreError};
