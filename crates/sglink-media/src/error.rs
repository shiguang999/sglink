// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-media` 的错误类型。

/// 媒体层错误（编解码 / 配置）。
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    /// OpenH264 编码失败。
    #[error("openh264 编码失败: {0}")]
    Encode(String),
    /// OpenH264 解码失败。
    #[error("openh264 解码失败: {0}")]
    Decode(String),
    /// YUV 帧非法（尺寸为奇数/为 0、平面长度不匹配、与编码器配置不一致等）。
    #[error("无效的 YUV 帧: {0}")]
    InvalidFrame(String),
    /// 编码器配置非法（尺寸超过 OpenH264 上限、帧率/码率为 0 等）。
    #[error("无效的编码器配置: {0}")]
    InvalidConfig(String),
}
