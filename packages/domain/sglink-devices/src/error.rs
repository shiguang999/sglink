// SPDX-License-Identifier: AGPL-3.0-or-later
//! 设备档案共用的错误类型。

use std::path::PathBuf;

use thiserror::Error;

/// 由 [`crate::DeviceStore`] 和记录归一化返回的错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DeviceError {
    /// 文件系统操作失败。
    #[error("failed to {action} `{path}`: {source}")]
    Io {
        /// 失败操作的简短描述（例如 `read`）。
        action: &'static str,
        /// 操作针对的路径。
        path: PathBuf,
        /// 底层操作系统错误。
        #[source]
        source: std::io::Error,
    },

    /// 文件不是有效 JSON，或顶层结构不符合预期。
    #[error("corrupt device store `{path}`: {message}")]
    Corrupt {
        /// 无法读取的存储路径。
        path: PathBuf,
        /// 解析器或 schema 的消息。
        message: String,
    },

    /// 文件由比本构建所能理解的更新版本写入。
    #[error(
        "unsupported device store version {found} in `{path}` (this build supports version {supported})"
    )]
    UnsupportedVersion {
        /// 文件中发现的版本。
        found: u32,
        /// 本构建支持的版本。
        supported: u32,
        /// 存储路径。
        path: PathBuf,
    },

    /// 文件中的一条记录未通过校验。
    #[error("invalid device record #{index} in `{path}`: {message}")]
    InvalidRecord {
        /// 记录在 `devices` 数组中的位置（从 1 开始）。
        index: usize,
        /// 存储路径。
        path: PathBuf,
        /// 记录被拒绝的原因。
        message: String,
    },

    /// 同一规范设备 ID 在文件中出现多次。
    #[error("duplicate device id `{0}` in device store")]
    DuplicateId(String),

    /// 移除空白后，提供的设备 ID 为空。
    #[error("device id must not be empty")]
    InvalidId,

    /// 调用 `add` 时使用的 ID 已存在。
    #[error("device `{0}` already exists")]
    AlreadyExists(String),

    /// 请求的设备 ID 不在存储中。
    #[error("device `{0}` not found")]
    NotFound(String),

    /// 保存操作需要绑定的路径，但存储没有绑定。
    #[error("device store has no bound path; call `save_to`, `set_path`, or load from a path")]
    NoPath,

    /// 存储无法序列化为 JSON。
    #[error("failed to serialize device store: {0}")]
    Serialize(String),
}
