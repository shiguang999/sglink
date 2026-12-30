// SPDX-License-Identifier: AGPL-3.0-or-later
//! 桌面输入模型（serde 可序列化，供 controller → host 传递）。
//!
//! 所有坐标/滚轮方向都采用**桌面常规约定**：原点在屏幕左上角，x 向右、y 向下；
//! 滚轮 `delta_x` 正值向右、`delta_y` 正值向下。与 [`sglink_interconnect::channel::InputEvent`]
//! 的归一化坐标不同，这里的 [`DesktopInput::MouseMove`] 是**绝对像素**。
//!
//! 线上/JSON 形状（内部标签 `type` + `snake_case`，字段名即本枚举字段名）：
//!
//! ```json
//! {"type":"mouse_move","x":960.0,"y":540.0}
//! {"type":"mouse_button","button":"left","down":true}
//! {"type":"wheel","delta_x":0,"delta_y":-3}
//! {"type":"key","key":"enter","down":true}
//! {"type":"key","key":{"char":"a"},"down":true}
//! {"type":"text","text":"hello"}
//! ```

use serde::{Deserialize, Serialize};

/// 鼠标按键：桌面远程控制常用的三种。
///
/// 序列化为 `snake_case`：`"left"` / `"right"` / `"middle"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    /// 左键。
    Left,
    /// 右键。
    Right,
    /// 中键（滚轮键）。
    Middle,
}

/// 具名键：跨平台的**语义键**，不绑定具体虚拟键码/扫描码。
///
/// 序列化为 `snake_case`（`"enter"`、`"arrow_up"`、`"page_down"`…）；字符键
/// [`NamedKey::Char`] 为 `{"char":"a"}`。修饰键（Ctrl/Alt/Shift/Meta）是**有状态**
/// 的：调用方发送 `down: true` 后必须再发送 `down: false` 释放。
///
/// 音量/媒体键对应 Android 24/25/91/164 与 85/87/88（见 [`crate::mapping`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamedKey {
    /// Enter / Return。
    Enter,
    /// Escape（Android BACK 也映射到它）。
    Esc,
    /// Tab。
    Tab,
    /// Backspace（Android DEL）。
    Backspace,
    /// Delete（Android FORWARD_DEL）。
    Delete,
    /// 空格。
    Space,
    /// 方向上。
    ArrowUp,
    /// 方向下。
    ArrowDown,
    /// 方向左。
    ArrowLeft,
    /// 方向右。
    ArrowRight,
    /// Home（行首 / Android HOME）。
    Home,
    /// End。
    End,
    /// Page Up。
    PageUp,
    /// Page Down。
    PageDown,
    /// 左/右 Control（不区分左右）。
    Ctrl,
    /// 左/右 Alt（macOS 为 Option）。
    Alt,
    /// 左/右 Shift。
    Shift,
    /// Meta（macOS Command / Windows 徽标 / Linux Super）。
    Meta,
    /// 音量加。
    VolumeUp,
    /// 音量减。
    VolumeDown,
    /// 静音。
    VolumeMute,
    /// 播放/暂停。
    MediaPlayPause,
    /// 下一曲。
    MediaNextTrack,
    /// 上一曲。
    MediaPrevTrack,
    /// 任意 Unicode 字符 —— 走 enigo 的 `Key::Unicode`（按当前键盘布局翻译为按键），
    /// 适合单个字符/快捷键；连续文本请用 [`DesktopInput::Text`]。
    Char(char),
}

/// 一条桌面输入事件。
///
/// 序列化使用内部标签 `type`（`snake_case`），见模块文档的 JSON 示例。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DesktopInput {
    /// 鼠标移动到**绝对屏幕像素**坐标（原点左上，x 向右、y 向下）。
    ///
    /// 注入时四舍五入到 `i32` 并饱和到 `i32` 范围；`NaN`/无穷会返回
    /// [`crate::InputError::Invalid`]。
    MouseMove {
        /// 屏幕 x 像素。
        x: f64,
        /// 屏幕 y 像素。
        y: f64,
    },
    /// 相对鼠标移动（P1-6 游戏/相对模式）：`dx`/`dy` 为相对位移像素（正右/正下）。
    MouseMoveRel {
        /// x 方向位移像素。
        dx: f64,
        /// y 方向位移像素。
        dy: f64,
    },
    /// 鼠标按键按下/抬起。
    MouseButton {
        /// 哪个键。
        button: MouseButton,
        /// `true` = 按下，`false` = 抬起。
        down: bool,
    },
    /// 滚轮。`delta_x` 正值向右、`delta_y` 正值向下；单位是 enigo 的 scroll
    /// 长度（一次 15° 刻度，具体滚动行数由系统设置决定），**不是像素**。
    /// 任一轴为 0 时跳过该轴；两个都为 0 则不产生事件。
    Wheel {
        /// 水平滚动量（正 → 右）。
        delta_x: i32,
        /// 垂直滚动量（正 → 下）。
        delta_y: i32,
    },
    /// 键盘按键（有状态；修饰键需显式抬起）或单个 Unicode 字符。
    Key {
        /// 语义键。
        key: NamedKey,
        /// `true` = 按下，`false` = 抬起。
        down: bool,
    },
    /// 文本输入（Unicode，按当前键盘布局/输入法注入；不能用于快捷键）。
    Text {
        /// 文本正文（可含中文/表情）。
        text: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_inputs() -> Vec<DesktopInput> {
        vec![
            DesktopInput::MouseMove { x: 12.5, y: -3.0 },
            DesktopInput::MouseButton {
                button: MouseButton::Left,
                down: true,
            },
            DesktopInput::MouseButton {
                button: MouseButton::Right,
                down: false,
            },
            DesktopInput::MouseButton {
                button: MouseButton::Middle,
                down: true,
            },
            DesktopInput::Wheel {
                delta_x: -2,
                delta_y: 3,
            },
            DesktopInput::Key {
                key: NamedKey::Enter,
                down: true,
            },
            DesktopInput::Key {
                key: NamedKey::ArrowUp,
                down: false,
            },
            DesktopInput::Key {
                key: NamedKey::Ctrl,
                down: true,
            },
            DesktopInput::Key {
                key: NamedKey::MediaPlayPause,
                down: true,
            },
            DesktopInput::Key {
                key: NamedKey::Char('a'),
                down: true,
            },
            DesktopInput::Key {
                key: NamedKey::Char('世'),
                down: false,
            },
            DesktopInput::Text {
                text: "hello 世界 🎉".into(),
            },
        ]
    }

    #[test]
    fn serde_roundtrip_all_variants() {
        for input in sample_inputs() {
            let encoded = serde_json::to_string(&input).unwrap();
            let decoded: DesktopInput = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, input, "roundtrip failed for {encoded}");
        }
    }

    #[test]
    fn serde_wire_shape_is_stable() {
        let cases = [
            (
                DesktopInput::MouseMove { x: 12.5, y: -3.0 },
                json!({"type": "mouse_move", "x": 12.5, "y": -3.0}),
            ),
            (
                DesktopInput::MouseButton {
                    button: MouseButton::Left,
                    down: true,
                },
                json!({"type": "mouse_button", "button": "left", "down": true}),
            ),
            (
                DesktopInput::MouseButton {
                    button: MouseButton::Right,
                    down: false,
                },
                json!({"type": "mouse_button", "button": "right", "down": false}),
            ),
            (
                DesktopInput::MouseButton {
                    button: MouseButton::Middle,
                    down: true,
                },
                json!({"type": "mouse_button", "button": "middle", "down": true}),
            ),
            (
                DesktopInput::Wheel {
                    delta_x: -2,
                    delta_y: 3,
                },
                json!({"type": "wheel", "delta_x": -2, "delta_y": 3}),
            ),
            (
                DesktopInput::Key {
                    key: NamedKey::Enter,
                    down: true,
                },
                json!({"type": "key", "key": "enter", "down": true}),
            ),
            (
                DesktopInput::Key {
                    key: NamedKey::ArrowUp,
                    down: false,
                },
                json!({"type": "key", "key": "arrow_up", "down": false}),
            ),
            (
                DesktopInput::Key {
                    key: NamedKey::PageDown,
                    down: true,
                },
                json!({"type": "key", "key": "page_down", "down": true}),
            ),
            (
                DesktopInput::Key {
                    key: NamedKey::Char('a'),
                    down: true,
                },
                json!({"type": "key", "key": {"char": "a"}, "down": true}),
            ),
            (
                DesktopInput::Text {
                    text: "hello".into(),
                },
                json!({"type": "text", "text": "hello"}),
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(serde_json::to_value(&input).unwrap(), expected);
            let decoded: DesktopInput = serde_json::from_value(expected).unwrap();
            assert_eq!(decoded, input);
        }
    }

    #[test]
    fn deserializes_plain_json_from_a_controller() {
        let move_event: DesktopInput =
            serde_json::from_str(r#"{"type":"mouse_move","x":960.0,"y":540.0}"#).unwrap();
        assert_eq!(move_event, DesktopInput::MouseMove { x: 960.0, y: 540.0 });
        let event: DesktopInput =
            serde_json::from_str(r#"{"type":"key","key":{"char":"A"},"down":true}"#).unwrap();
        assert_eq!(
            event,
            DesktopInput::Key {
                key: NamedKey::Char('A'),
                down: true
            }
        );
    }

    #[test]
    fn unknown_tag_or_variant_is_rejected() {
        assert!(
            serde_json::from_str::<DesktopInput>(r#"{"type":"touch","x":1.0,"y":2.0}"#).is_err()
        );
        assert!(serde_json::from_str::<DesktopInput>(r#"{"type":"mouse_move","x":1.0}"#).is_err());
        assert!(serde_json::from_str::<MouseButton>(r#""side""#).is_err());
    }
}
