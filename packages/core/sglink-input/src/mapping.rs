// SPDX-License-Identifier: AGPL-3.0-or-later
//! 手机 [`InputEvent`] → 桌面 [`DesktopInput`] 映射。
//!
//! [`sglink_interconnect::channel::InputEvent`] 的 Tap/Swipe 坐标是 **0.0–1.0 的归一化值**，
//! 映射时按屏幕像素尺寸换算为绝对像素并 clamp：
//!
//! ```text
//! pixel = round(clamp(normalized, 0.0, 1.0) * (extent - 1))    // extent = screen_w / screen_h
//! ```
//!
//! 即 `0.0 → 0`、`1.0 → extent - 1`（最后一个像素），越界/NaN 都被夹住；`screen_w == 0`
//! 或 `screen_h == 0` 时无法换算指针位置，Tap/Swipe 返回**空 Vec**（不注入、不 panic），
//! Key/Text 不受影响。
//!
//! | `InputEvent` | 产生的 `DesktopInput` 序列 |
//! |---|---|
//! | `Tap { x, y }` | `MouseMove(px, py)` → `MouseButton(Left, down)` → `MouseButton(Left, up)` |
//! | `Swipe { from_*, to_*, duration_ms }` | `MouseMove(from)` → `Left down` → 线性插值的 `SWIPE_STEPS` 个 `MouseMove`（第 8 个恰为 `to`）→ `Left up` |
//! | `Key { code, down }` | 查 Android keycode 表（[`android_keycode_to_named_key`]）→ 命中则 `Key { key, down }`，未知码返回空 Vec |
//! | `Text { text }` | 原样透传为 `Text { text }`（含空串/Unicode） |
//!
//! `Swipe::duration_ms` 目前**被忽略**（[`DesktopInput`] 不含时序字段，enigo 也是同步注入）；
//! 如需限速，由调用方按时间拆分/节流。Swipe 的中间点固定 `SWIPE_STEPS` 个，与时长无关。

use sglink_interconnect::channel::InputEvent;

use crate::{DesktopInput, MouseButton, NamedKey};

/// 一次 Swipe 在按下与抬起之间发出的 `MouseMove` 数量（含终点，固定 8 个）。
///
/// 因此一条 Swipe 总是产生 `1 + 1 + SWIPE_STEPS + 1 = 11` 条 [`DesktopInput`]。
/// 起点到终点之间按 `step / SWIPE_STEPS` 线性插值（像素空间，四舍五入）。
pub const SWIPE_STEPS: usize = 8;

/// Android `KeyEvent.KEYCODE_*` 常量（AOSP `android.view.KeyEvent`，仅列出映射表用到的）。
///
/// 数值与 Android 平台常量一致，便于 controller / 测试直接引用而不用写魔数。
pub mod android {
    /// `KEYCODE_HOME`。
    pub const HOME: u32 = 3;
    /// `KEYCODE_BACK`（桌面映射为 Esc）。
    pub const BACK: u32 = 4;
    /// `KEYCODE_DPAD_UP`。
    pub const DPAD_UP: u32 = 19;
    /// `KEYCODE_DPAD_DOWN`。
    pub const DPAD_DOWN: u32 = 20;
    /// `KEYCODE_DPAD_LEFT`。
    pub const DPAD_LEFT: u32 = 21;
    /// `KEYCODE_DPAD_RIGHT`。
    pub const DPAD_RIGHT: u32 = 22;
    /// `KEYCODE_DPAD_CENTER`（映射为 Enter）。
    pub const DPAD_CENTER: u32 = 23;
    /// `KEYCODE_VOLUME_UP`。
    pub const VOLUME_UP: u32 = 24;
    /// `KEYCODE_VOLUME_DOWN`。
    pub const VOLUME_DOWN: u32 = 25;
    /// `KEYCODE_ALT_LEFT`。
    pub const ALT_LEFT: u32 = 57;
    /// `KEYCODE_ALT_RIGHT`。
    pub const ALT_RIGHT: u32 = 58;
    /// `KEYCODE_SHIFT_LEFT`。
    pub const SHIFT_LEFT: u32 = 59;
    /// `KEYCODE_SHIFT_RIGHT`。
    pub const SHIFT_RIGHT: u32 = 60;
    /// `KEYCODE_TAB`。
    pub const TAB: u32 = 61;
    /// `KEYCODE_SPACE`。
    pub const SPACE: u32 = 62;
    /// `KEYCODE_ENTER`。
    pub const ENTER: u32 = 66;
    /// `KEYCODE_DEL`（Backspace）。
    pub const DEL: u32 = 67;
    /// `KEYCODE_MEDIA_PLAY_PAUSE`。
    pub const MEDIA_PLAY_PAUSE: u32 = 85;
    /// `KEYCODE_MEDIA_NEXT`。
    pub const MEDIA_NEXT: u32 = 87;
    /// `KEYCODE_MEDIA_PREVIOUS`。
    pub const MEDIA_PREVIOUS: u32 = 88;
    /// `KEYCODE_MUTE`。
    pub const MUTE: u32 = 91;
    /// `KEYCODE_PAGE_UP`。
    pub const PAGE_UP: u32 = 92;
    /// `KEYCODE_PAGE_DOWN`。
    pub const PAGE_DOWN: u32 = 93;
    /// `KEYCODE_ESCAPE`。
    pub const ESCAPE: u32 = 111;
    /// `KEYCODE_FORWARD_DEL`（Delete）。
    pub const FORWARD_DEL: u32 = 112;
    /// `KEYCODE_CTRL_LEFT`。
    pub const CTRL_LEFT: u32 = 113;
    /// `KEYCODE_CTRL_RIGHT`。
    pub const CTRL_RIGHT: u32 = 114;
    /// `KEYCODE_META_LEFT`。
    pub const META_LEFT: u32 = 117;
    /// `KEYCODE_META_RIGHT`。
    pub const META_RIGHT: u32 = 118;
    /// `KEYCODE_MOVE_HOME`。
    pub const MOVE_HOME: u32 = 122;
    /// `KEYCODE_MOVE_END`。
    pub const MOVE_END: u32 = 123;
    /// `KEYCODE_VOLUME_MUTE`。
    pub const VOLUME_MUTE: u32 = 164;
}

/// Android keycode → 桌面语义键。
///
/// 映射表（完整，未列出的 keycode 返回 `None` 并被 [`map_interconnect_event`] 忽略）：
///
/// | Android keycode | 桌面键 |
/// |---|---|
/// | `HOME(3)` / `MOVE_HOME(122)` | [`NamedKey::Home`] |
/// | `BACK(4)` / `ESCAPE(111)` | [`NamedKey::Esc`] |
/// | `DPAD_UP(19)` / `DOWN(20)` / `LEFT(21)` / `RIGHT(22)` | 方向键 |
/// | `DPAD_CENTER(23)` / `ENTER(66)` | [`NamedKey::Enter`] |
/// | `VOLUME_UP(24)` / `VOLUME_DOWN(25)` / `MUTE(91)` / `VOLUME_MUTE(164)` | 音量键 |
/// | `ALT_LEFT(57)` / `ALT_RIGHT(58)` | [`NamedKey::Alt`] |
/// | `SHIFT_LEFT(59)` / `SHIFT_RIGHT(60)` | [`NamedKey::Shift`] |
/// | `TAB(61)` / `SPACE(62)` | Tab / 空格 |
/// | `DEL(67)` | [`NamedKey::Backspace`] |
/// | `MEDIA_PLAY_PAUSE(85)` / `MEDIA_NEXT(87)` / `MEDIA_PREVIOUS(88)` | 媒体键 |
/// | `PAGE_UP(92)` / `PAGE_DOWN(93)` | 翻页键 |
/// | `FORWARD_DEL(112)` | [`NamedKey::Delete`] |
/// | `CTRL_LEFT(113)` / `CTRL_RIGHT(114)` | [`NamedKey::Ctrl`] |
/// | `META_LEFT(117)` / `META_RIGHT(118)` | [`NamedKey::Meta`] |
/// | `MOVE_END(123)` | [`NamedKey::End`] |
///
/// 不映射的典型 keycode：`POWER(26)`（避免误关机）、`MENU(82)`、`SEARCH(84)`、
/// `MEDIA_STOP(86)`、`MEDIA_REWIND(89)`、`MEDIA_FAST_FORWARD(90)`、字母/数字键
/// （文本走 `InputEvent::Text`；若需快捷键可由 controller 直接发 `DesktopInput::Key`）。
/// 把桌面键盘的 **DOM 风格键名**（`KeyA`、`Digit1`、`Enter`、`ArrowUp`、`ControlLeft`…）映射为 [`NamedKey`]。
///
/// 用于控制端（桌面/Web）发来的 `InputEvent::KeyName`：被控端不需要知道对方的键码表，只认这套名字。
/// 未知键名返回 `None`（调用方忽略该事件）。
pub fn named_key_from_name(name: &str) -> Option<NamedKey> {
    let key = match name {
        "Enter" | "NumpadEnter" => NamedKey::Enter,
        "Escape" => NamedKey::Esc,
        "Tab" => NamedKey::Tab,
        "Backspace" => NamedKey::Backspace,
        "Delete" => NamedKey::Delete,
        "Space" => NamedKey::Space,
        "ArrowUp" => NamedKey::ArrowUp,
        "ArrowDown" => NamedKey::ArrowDown,
        "ArrowLeft" => NamedKey::ArrowLeft,
        "ArrowRight" => NamedKey::ArrowRight,
        "Home" => NamedKey::Home,
        "End" => NamedKey::End,
        "PageUp" => NamedKey::PageUp,
        "PageDown" => NamedKey::PageDown,
        "ControlLeft" | "ControlRight" => NamedKey::Ctrl,
        "ShiftLeft" | "ShiftRight" => NamedKey::Shift,
        "AltLeft" | "AltRight" => NamedKey::Alt,
        "MetaLeft" | "MetaRight" => NamedKey::Meta,
        "Minus" => NamedKey::Char('-'),
        "Equal" => NamedKey::Char('='),
        "BracketLeft" => NamedKey::Char('['),
        "BracketRight" => NamedKey::Char(']'),
        "Backslash" => NamedKey::Char('\\'),
        "Semicolon" => NamedKey::Char(';'),
        "Quote" => NamedKey::Char('\''),
        "Backquote" => NamedKey::Char('`'),
        "Comma" => NamedKey::Char(','),
        "Period" => NamedKey::Char('.'),
        "Slash" => NamedKey::Char('/'),
        other => {
            if let Some(rest) = other.strip_prefix("Key") {
                let mut chars = rest.chars();
                let ch = chars.next()?;
                if chars.next().is_some() || !ch.is_ascii_alphabetic() {
                    return None;
                }
                NamedKey::Char(ch.to_ascii_lowercase())
            } else {
                let rest = other.strip_prefix("Digit")?;
                let mut chars = rest.chars();
                let ch = chars.next()?;
                if chars.next().is_some() || !ch.is_ascii_digit() {
                    return None;
                }
                NamedKey::Char(ch)
            }
        }
    };
    Some(key)
}

pub fn android_keycode_to_named_key(code: u32) -> Option<NamedKey> {
    use android as k;
    let key = match code {
        k::HOME | k::MOVE_HOME => NamedKey::Home,
        k::BACK | k::ESCAPE => NamedKey::Esc,
        k::DPAD_UP => NamedKey::ArrowUp,
        k::DPAD_DOWN => NamedKey::ArrowDown,
        k::DPAD_LEFT => NamedKey::ArrowLeft,
        k::DPAD_RIGHT => NamedKey::ArrowRight,
        k::DPAD_CENTER | k::ENTER => NamedKey::Enter,
        k::VOLUME_UP => NamedKey::VolumeUp,
        k::VOLUME_DOWN => NamedKey::VolumeDown,
        k::MUTE | k::VOLUME_MUTE => NamedKey::VolumeMute,
        k::ALT_LEFT | k::ALT_RIGHT => NamedKey::Alt,
        k::SHIFT_LEFT | k::SHIFT_RIGHT => NamedKey::Shift,
        k::TAB => NamedKey::Tab,
        k::SPACE => NamedKey::Space,
        k::DEL => NamedKey::Backspace,
        k::MEDIA_PLAY_PAUSE => NamedKey::MediaPlayPause,
        k::MEDIA_NEXT => NamedKey::MediaNextTrack,
        k::MEDIA_PREVIOUS => NamedKey::MediaPrevTrack,
        k::PAGE_UP => NamedKey::PageUp,
        k::PAGE_DOWN => NamedKey::PageDown,
        k::FORWARD_DEL => NamedKey::Delete,
        k::CTRL_LEFT | k::CTRL_RIGHT => NamedKey::Ctrl,
        k::META_LEFT | k::META_RIGHT => NamedKey::Meta,
        k::MOVE_END => NamedKey::End,
        _ => return None,
    };
    Some(key)
}

/// 把一条手机 [`InputEvent`] 映射为零条或多条 [`DesktopInput`]。
///
/// - `screen_w` / `screen_h`：被控桌面（主显示器）的像素尺寸，通常由
///   [`crate::EnigoInjector::screen_size`] 查询，或来自采集帧的分辨率。
/// - `Tap`/`Swipe` 的归一化坐标会被 clamp 到 `[0, 1]`，再映射为 `[0, extent - 1]` 的整数
///   像素（四舍五入）；NaN 按 0 处理。
/// - `screen_w == 0` 或 `screen_h == 0`：Tap/Swipe 返回空 Vec；Key/Text 正常映射。
/// - 未知 Android keycode：返回空 Vec（忽略该事件）。
/// - `Swipe::duration_ms`：仅作协议字段保留，本函数忽略（见模块文档）。
///
/// 返回的序列可直接交给 [`crate::InputInjector::inject_all`]。
///
/// ```
/// use sglink_input::{map_interconnect_event, DesktopInput, MouseButton};
/// use sglink_interconnect::channel::InputEvent;
///
/// let events = map_interconnect_event(&InputEvent::Tap { x: 0.5, y: 0.5 }, 100, 100);
/// assert_eq!(
///     events,
///     vec![
///         DesktopInput::MouseMove { x: 50.0, y: 50.0 },
///         DesktopInput::MouseButton { button: MouseButton::Left, down: true },
///         DesktopInput::MouseButton { button: MouseButton::Left, down: false },
///     ]
/// );
/// ```
pub fn map_interconnect_event(
    event: &InputEvent,
    screen_w: u32,
    screen_h: u32,
) -> Vec<DesktopInput> {
    match event {
        InputEvent::Tap { x, y } => {
            if screen_w == 0 || screen_h == 0 {
                return Vec::new();
            }
            let (x, y) = normalized_to_pixel(*x, *y, screen_w, screen_h);
            vec![
                move_to(x, y),
                DesktopInput::MouseButton {
                    button: MouseButton::Left,
                    down: true,
                },
                DesktopInput::MouseButton {
                    button: MouseButton::Left,
                    down: false,
                },
            ]
        }
        InputEvent::Swipe {
            from_x,
            from_y,
            to_x,
            to_y,
            // 仅协议字段；DesktopInput 没有时序，enigo 同步注入，因此忽略。
            duration_ms: _,
        } => {
            if screen_w == 0 || screen_h == 0 {
                return Vec::new();
            }
            let from = normalized_to_pixel(*from_x, *from_y, screen_w, screen_h);
            let to = normalized_to_pixel(*to_x, *to_y, screen_w, screen_h);
            let mut events = Vec::with_capacity(SWIPE_STEPS + 3);
            events.push(move_to(from.0, from.1));
            events.push(DesktopInput::MouseButton {
                button: MouseButton::Left,
                down: true,
            });
            for step in 1..=SWIPE_STEPS {
                let (x, y) = if step == SWIPE_STEPS {
                    to
                } else {
                    let t = step as f64 / SWIPE_STEPS as f64;
                    let interpolate = |start: i32, end: i32| -> i32 {
                        let value = f64::from(start) + (f64::from(end) - f64::from(start)) * t;
                        value.round().clamp(0.0, f64::from(i32::MAX)) as i32
                    };
                    (interpolate(from.0, to.0), interpolate(from.1, to.1))
                };
                events.push(move_to(x, y));
            }
            events.push(DesktopInput::MouseButton {
                button: MouseButton::Left,
                down: false,
            });
            events
        }
        InputEvent::Move { x, y } => {
            if screen_w == 0 || screen_h == 0 {
                return Vec::new();
            }
            let (x, y) = normalized_to_pixel(*x, *y, screen_w, screen_h);
            vec![move_to(x, y)]
        }
        InputEvent::Button { button, down } => {
            let button = match button {
                0 => MouseButton::Left,
                1 => MouseButton::Right,
                2 => MouseButton::Middle,
                _ => return Vec::new(),
            };
            vec![DesktopInput::MouseButton {
                button,
                down: *down,
            }]
        }
        InputEvent::MoveRel { dx, dy } => {
            if screen_w == 0 || screen_h == 0 {
                return Vec::new();
            }
            let clamp = |value: f32| {
                if value.is_nan() {
                    0.0
                } else {
                    value.clamp(-1.0, 1.0)
                }
            };
            vec![DesktopInput::MouseMoveRel {
                dx: f64::from(clamp(*dx)) * f64::from(screen_w),
                dy: f64::from(clamp(*dy)) * f64::from(screen_h),
            }]
        }
        InputEvent::Wheel { delta_x, delta_y } => {
            if *delta_x == 0 && *delta_y == 0 {
                return Vec::new();
            }
            vec![DesktopInput::Wheel {
                delta_x: *delta_x,
                delta_y: *delta_y,
            }]
        }
        InputEvent::KeyName { name, down } => match named_key_from_name(name) {
            Some(key) => vec![DesktopInput::Key { key, down: *down }],
            None => Vec::new(),
        },
        // 剪贴板 / 画质设置不是桌面输入事件：由 HostSession 单独处理，这里不映射。
        InputEvent::Clipboard { .. }
        | InputEvent::VideoSettings { .. }
        | InputEvent::SelectDisplay { .. } => Vec::new(),
        InputEvent::Text { text } => vec![DesktopInput::Text { text: text.clone() }],
        InputEvent::Key { code, down } => match android_keycode_to_named_key(*code) {
            Some(key) => vec![DesktopInput::Key { key, down: *down }],
            None => Vec::new(),
        },
    }
}

fn move_to(x: i32, y: i32) -> DesktopInput {
    DesktopInput::MouseMove {
        x: f64::from(x),
        y: f64::from(y),
    }
}

fn normalized_to_pixel(x: f32, y: f32, screen_w: u32, screen_h: u32) -> (i32, i32) {
    (
        normalized_axis_to_pixel(x, screen_w),
        normalized_axis_to_pixel(y, screen_h),
    )
}

/// `value ∈ [0, 1]` → `[0, extent - 1]` 的整数像素；NaN → 0；越界 clamp。
fn normalized_axis_to_pixel(value: f32, extent: u32) -> i32 {
    if extent == 0 {
        return 0;
    }
    let last = f64::from(extent - 1);
    let normalized = if value.is_nan() {
        0.0
    } else {
        f64::from(value).clamp(0.0, 1.0)
    };
    (normalized * last).round().clamp(0.0, f64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(x: i32, y: i32) -> DesktopInput {
        DesktopInput::MouseMove {
            x: f64::from(x),
            y: f64::from(y),
        }
    }

    fn left_down() -> DesktopInput {
        DesktopInput::MouseButton {
            button: MouseButton::Left,
            down: true,
        }
    }

    fn left_up() -> DesktopInput {
        DesktopInput::MouseButton {
            button: MouseButton::Left,
            down: false,
        }
    }

    fn key(key: NamedKey, down: bool) -> DesktopInput {
        DesktopInput::Key { key, down }
    }

    fn map_event(event: &InputEvent, screen_w: u32, screen_h: u32) -> Vec<DesktopInput> {
        map_interconnect_event(event, screen_w, screen_h)
    }

    #[test]
    fn tap_maps_to_move_press_release() {
        let events = map_event(&InputEvent::Tap { x: 0.5, y: 0.25 }, 1920, 1080);
        assert_eq!(events, vec![mv(960, 270), left_down(), left_up()]);
    }

    #[test]
    fn move_and_button_map_to_desktop_move_and_press_release() {
        assert_eq!(
            map_event(&InputEvent::Move { x: 0.5, y: 0.25 }, 1920, 1080),
            vec![mv(960, 270)]
        );
        assert_eq!(
            map_event(
                &InputEvent::Button {
                    button: 0,
                    down: true
                },
                1920,
                1080
            ),
            vec![left_down()]
        );
        assert_eq!(
            map_event(
                &InputEvent::Button {
                    button: 0,
                    down: false
                },
                1920,
                1080
            ),
            vec![left_up()]
        );
        assert!(
            map_event(
                &InputEvent::Button {
                    button: 9,
                    down: true
                },
                1920,
                1080
            )
            .is_empty()
        );
        assert!(map_event(&InputEvent::Move { x: 0.5, y: 0.5 }, 0, 0).is_empty());
    }

    #[test]
    fn drag_sequence_is_move_down_moves_up_in_order() {
        // 控制端拖动窗口：按下（Move+Button down）→ 移动若干 → 抬起（Button up）。
        let mut out = Vec::new();
        out.extend(map_event(&InputEvent::Move { x: 0.2, y: 0.2 }, 100, 100));
        out.extend(map_event(
            &InputEvent::Button {
                button: 0,
                down: true,
            },
            100,
            100,
        ));
        out.extend(map_event(&InputEvent::Move { x: 0.5, y: 0.5 }, 100, 100));
        out.extend(map_event(&InputEvent::Move { x: 0.8, y: 0.8 }, 100, 100));
        out.extend(map_event(
            &InputEvent::Button {
                button: 0,
                down: false,
            },
            100,
            100,
        ));
        assert_eq!(
            out,
            vec![mv(20, 20), left_down(), mv(50, 50), mv(79, 79), left_up(),]
        );
    }

    #[test]
    fn relative_move_scales_to_screen_pixels_and_clamps() {
        assert_eq!(
            map_event(&InputEvent::MoveRel { dx: 0.25, dy: -0.5 }, 1000, 500),
            vec![DesktopInput::MouseMoveRel {
                dx: 250.0,
                dy: -250.0
            }]
        );
        assert_eq!(
            map_event(&InputEvent::MoveRel { dx: 2.0, dy: -2.0 }, 1000, 500),
            vec![DesktopInput::MouseMoveRel {
                dx: 1000.0,
                dy: -500.0
            }]
        );
        assert!(map_event(&InputEvent::MoveRel { dx: 0.1, dy: 0.1 }, 0, 0).is_empty());
    }

    #[test]
    fn wheel_and_named_keys_map_to_desktop_inputs() {
        assert_eq!(
            map_event(
                &InputEvent::Wheel {
                    delta_x: 0,
                    delta_y: -3
                },
                100,
                100
            ),
            vec![DesktopInput::Wheel {
                delta_x: 0,
                delta_y: -3
            }]
        );
        assert!(
            map_event(
                &InputEvent::Wheel {
                    delta_x: 0,
                    delta_y: 0
                },
                100,
                100
            )
            .is_empty()
        );
        assert_eq!(
            map_event(
                &InputEvent::KeyName {
                    name: "KeyA".into(),
                    down: true
                },
                100,
                100
            ),
            vec![DesktopInput::Key {
                key: NamedKey::Char('a'),
                down: true
            }]
        );
        assert_eq!(
            map_event(
                &InputEvent::KeyName {
                    name: "ControlLeft".into(),
                    down: true
                },
                100,
                100
            ),
            vec![DesktopInput::Key {
                key: NamedKey::Ctrl,
                down: true
            }]
        );
        assert!(
            map_event(
                &InputEvent::KeyName {
                    name: "Nope".into(),
                    down: true
                },
                100,
                100
            )
            .is_empty()
        );
        // 切换显示器不是桌面输入：不产生 DesktopInput
        assert!(map_event(&InputEvent::SelectDisplay { index: 1 }, 100, 100).is_empty());
        // 画质设置不是桌面输入：不产生 DesktopInput
        assert!(
            map_event(
                &InputEvent::VideoSettings {
                    fps: 15,
                    bitrate_bps: 1_500_000
                },
                100,
                100
            )
            .is_empty()
        );
        // 剪贴板不是桌面输入：不产生 DesktopInput
        assert!(
            map_event(
                &InputEvent::Clipboard {
                    text: "你好".into()
                },
                100,
                100
            )
            .is_empty()
        );
        assert_eq!(named_key_from_name("Digit7"), Some(NamedKey::Char('7')));
        assert_eq!(named_key_from_name("ArrowUp"), Some(NamedKey::ArrowUp));
        assert_eq!(named_key_from_name("Enter"), Some(NamedKey::Enter));
    }

    #[test]
    fn tap_maps_max_corner_to_last_pixel() {
        assert_eq!(
            map_event(&InputEvent::Tap { x: 1.0, y: 0.0 }, 1920, 1080),
            vec![mv(1919, 0), left_down(), left_up()]
        );
        assert_eq!(
            map_event(&InputEvent::Tap { x: 0.0, y: 1.0 }, 1920, 1080),
            vec![mv(0, 1079), left_down(), left_up()]
        );
        // 1×1 屏幕：任何归一化坐标都落到唯一的 (0, 0) 像素。
        assert_eq!(
            map_event(&InputEvent::Tap { x: 0.7, y: 0.9 }, 1, 1),
            vec![mv(0, 0), left_down(), left_up()]
        );
    }

    #[test]
    fn tap_clamps_out_of_range_and_non_finite_coordinates() {
        assert_eq!(
            map_event(&InputEvent::Tap { x: -0.75, y: 1.5 }, 1920, 1080),
            vec![mv(0, 1079), left_down(), left_up()]
        );
        assert_eq!(
            map_event(&InputEvent::Tap { x: 2.0, y: -3.0 }, 1920, 1080),
            vec![mv(1919, 0), left_down(), left_up()]
        );
        assert_eq!(
            map_event(
                &InputEvent::Tap {
                    x: f32::NAN,
                    y: f32::INFINITY,
                },
                1920,
                1080
            ),
            vec![mv(0, 1079), left_down(), left_up()]
        );
        assert_eq!(
            map_event(
                &InputEvent::Tap {
                    x: f32::NEG_INFINITY,
                    y: 0.5,
                },
                1920,
                1080
            ),
            vec![mv(0, 540), left_down(), left_up()]
        );
    }

    #[test]
    fn zero_screen_dimensions_skip_only_pointer_events() {
        for (screen_w, screen_h) in [(0, 1080), (1920, 0), (0, 0)] {
            assert!(map_event(&InputEvent::Tap { x: 0.5, y: 0.5 }, screen_w, screen_h).is_empty());
            assert!(
                map_event(
                    &InputEvent::Swipe {
                        from_x: 0.1,
                        from_y: 0.1,
                        to_x: 0.9,
                        to_y: 0.9,
                        duration_ms: 120,
                    },
                    screen_w,
                    screen_h
                )
                .is_empty()
            );
            assert_eq!(
                map_event(
                    &InputEvent::Text {
                        text: "still".into()
                    },
                    screen_w,
                    screen_h
                ),
                vec![DesktopInput::Text {
                    text: "still".into()
                }]
            );
            assert_eq!(
                map_event(
                    &InputEvent::Key {
                        code: android::ENTER,
                        down: true
                    },
                    screen_w,
                    screen_h
                ),
                vec![key(NamedKey::Enter, true)]
            );
        }
    }

    #[test]
    fn swipe_maps_to_move_press_interpolated_moves_release() {
        let events = map_event(
            &InputEvent::Swipe {
                from_x: 0.0,
                from_y: 0.0,
                to_x: 1.0,
                to_y: 1.0,
                duration_ms: 200,
            },
            100,
            100,
        );
        let interpolated = [
            (12, 12),
            (25, 25),
            (37, 37),
            (50, 50),
            (62, 62),
            (74, 74),
            (87, 87),
            (99, 99),
        ];
        let mut expected = vec![mv(0, 0), left_down()];
        expected.extend(interpolated.into_iter().map(|(x, y)| mv(x, y)));
        expected.push(left_up());
        assert_eq!(events, expected);
        assert_eq!(events.len(), 1 + 1 + SWIPE_STEPS + 1);
    }

    #[test]
    fn swipe_clamps_endpoints_and_stays_in_bounds() {
        // 100×50 屏幕；起点被夹到左上 (0, 49)，终点被夹到右下 (99, 0)。
        let events = map_event(
            &InputEvent::Swipe {
                from_x: -3.0,
                from_y: 2.0,
                to_x: 4.0,
                to_y: -5.0,
                duration_ms: 50,
            },
            100,
            50,
        );
        let moves: Vec<(f64, f64)> = events
            .iter()
            .filter_map(|event| match event {
                DesktopInput::MouseMove { x, y } => Some((*x, *y)),
                _ => None,
            })
            .collect();
        assert_eq!(moves.len(), SWIPE_STEPS + 1);
        assert_eq!(moves.first(), Some(&(0.0, 49.0)));
        assert_eq!(moves.last(), Some(&(99.0, 0.0)));
        assert!(
            moves
                .iter()
                .all(|&(x, y)| (0.0..=99.0).contains(&x) && (0.0..=49.0).contains(&y)),
            "all interpolated points must stay inside the screen: {moves:?}"
        );
        assert_eq!(events[1], left_down());
        assert_eq!(events.last(), Some(&left_up()));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, DesktopInput::MouseButton { down: true, .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, DesktopInput::MouseButton { down: false, .. }))
                .count(),
            1
        );
    }

    #[test]
    fn swipe_with_identical_endpoints_still_presses_moves_and_releases() {
        let events = map_event(
            &InputEvent::Swipe {
                from_x: 0.5,
                from_y: 0.5,
                to_x: 0.5,
                to_y: 0.5,
                duration_ms: 0,
            },
            10,
            10,
        );
        // 0.5 * 9 = 4.5 → round 5。
        let mut expected = vec![mv(5, 5), left_down()];
        expected.extend((0..SWIPE_STEPS).map(|_| mv(5, 5)));
        expected.push(left_up());
        assert_eq!(events, expected);
    }

    #[test]
    fn swipe_duration_is_ignored() {
        let swipe = |duration_ms| InputEvent::Swipe {
            from_x: 0.2,
            from_y: 0.5,
            to_x: 0.8,
            to_y: 0.5,
            duration_ms,
        };
        assert_eq!(
            map_event(&swipe(0), 1000, 100),
            map_event(&swipe(10_000), 1000, 100)
        );
    }

    #[test]
    fn swipe_horizontal_interpolation_on_wide_screen() {
        let events = map_event(
            &InputEvent::Swipe {
                from_x: 0.2,
                from_y: 0.5,
                to_x: 0.8,
                to_y: 0.5,
                duration_ms: 100,
            },
            1000,
            100,
        );
        // 起点 (round(0.2*999)=200, round(0.5*99)=50)；终点 (799, 50)。
        let xs: Vec<f64> = events
            .iter()
            .filter_map(|event| match event {
                DesktopInput::MouseMove { x, y } => {
                    assert_eq!(*y, 50.0);
                    Some(*x)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            xs,
            [
                200.0, 275.0, 350.0, 425.0, 500.0, 574.0, 649.0, 724.0, 799.0
            ]
        );
    }

    #[test]
    fn text_maps_one_to_one_including_unicode_and_empty() {
        for text in ["hello", "你好，世界 🎉", "", "line\nbreak"] {
            let events = map_event(&InputEvent::Text { text: text.into() }, 1920, 1080);
            assert_eq!(
                events,
                vec![DesktopInput::Text { text: text.into() }],
                "text {text:?}"
            );
        }
    }

    /// 映射表（与 [`android_keycode_to_named_key`] 文档一致）。
    const KEY_CASES: &[(u32, NamedKey)] = &[
        (android::HOME, NamedKey::Home),
        (android::BACK, NamedKey::Esc),
        (android::DPAD_UP, NamedKey::ArrowUp),
        (android::DPAD_DOWN, NamedKey::ArrowDown),
        (android::DPAD_LEFT, NamedKey::ArrowLeft),
        (android::DPAD_RIGHT, NamedKey::ArrowRight),
        (android::DPAD_CENTER, NamedKey::Enter),
        (android::VOLUME_UP, NamedKey::VolumeUp),
        (android::VOLUME_DOWN, NamedKey::VolumeDown),
        (android::ALT_LEFT, NamedKey::Alt),
        (android::ALT_RIGHT, NamedKey::Alt),
        (android::SHIFT_LEFT, NamedKey::Shift),
        (android::SHIFT_RIGHT, NamedKey::Shift),
        (android::TAB, NamedKey::Tab),
        (android::SPACE, NamedKey::Space),
        (android::ENTER, NamedKey::Enter),
        (android::DEL, NamedKey::Backspace),
        (android::MEDIA_PLAY_PAUSE, NamedKey::MediaPlayPause),
        (android::MEDIA_NEXT, NamedKey::MediaNextTrack),
        (android::MEDIA_PREVIOUS, NamedKey::MediaPrevTrack),
        (android::MUTE, NamedKey::VolumeMute),
        (android::PAGE_UP, NamedKey::PageUp),
        (android::PAGE_DOWN, NamedKey::PageDown),
        (android::ESCAPE, NamedKey::Esc),
        (android::FORWARD_DEL, NamedKey::Delete),
        (android::CTRL_LEFT, NamedKey::Ctrl),
        (android::CTRL_RIGHT, NamedKey::Ctrl),
        (android::META_LEFT, NamedKey::Meta),
        (android::META_RIGHT, NamedKey::Meta),
        (android::MOVE_HOME, NamedKey::Home),
        (android::MOVE_END, NamedKey::End),
        (android::VOLUME_MUTE, NamedKey::VolumeMute),
    ];

    #[test]
    fn android_keycodes_map_to_named_keys_preserving_down() {
        for &(code, named) in KEY_CASES {
            assert_eq!(
                android_keycode_to_named_key(code),
                Some(named),
                "code {code} should map to {named:?}"
            );
            assert_eq!(
                map_event(&InputEvent::Key { code, down: true }, 100, 100),
                vec![key(named, true)],
                "down for code {code}"
            );
            assert_eq!(
                map_event(&InputEvent::Key { code, down: false }, 100, 100),
                vec![key(named, false)],
                "up for code {code}"
            );
        }
    }

    #[test]
    fn unknown_android_keycodes_are_ignored() {
        for code in [0, 1, 26, 82, 84, 86, 89, 90, 187, 9999, u32::MAX] {
            assert_eq!(
                android_keycode_to_named_key(code),
                None,
                "code {code} must not be mapped"
            );
            assert!(
                map_event(&InputEvent::Key { code, down: true }, 100, 100).is_empty(),
                "code {code} must produce no events"
            );
        }
        // 0..=1000 里只有 KEY_CASES 列出的那些会命中（防止漏改文档/测试表）。
        let mapped_below_1000 = (0..=1000)
            .filter(|code| android_keycode_to_named_key(*code).is_some())
            .count();
        assert_eq!(mapped_below_1000, KEY_CASES.len());
    }

    #[test]
    fn key_mapping_ignores_screen_size() {
        assert_eq!(
            map_event(
                &InputEvent::Key {
                    code: android::HOME,
                    down: true
                },
                0,
                0
            ),
            vec![key(NamedKey::Home, true)]
        );
    }
}
