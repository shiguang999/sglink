// SPDX-License-Identifier: AGPL-3.0-or-later
//! 输入注入后端：[`InputInjector`] trait、enigo 0.6 真实实现 [`EnigoInjector`]、
//! 测试用 [`MockInjector`]。

use enigo::{
    Axis, Button as EnigoButton, Coordinate, Direction, Enigo, Key as EnigoKey, Keyboard, Mouse,
    Settings,
};

use crate::{DesktopInput, InputError, MouseButton, NamedKey};

/// 桌面输入注入器。
///
/// 调用方按顺序对每条 [`DesktopInput`] 调用 [`InputInjector::inject`]；批处理可用
/// 默认方法 [`InputInjector::inject_all`]（遇错即停，**不回滚**已注入的事件）。
pub trait InputInjector {
    /// 注入一条事件（同步；可能阻塞在系统调用上）。
    fn inject(&mut self, event: &DesktopInput) -> Result<(), InputError>;

    /// 按顺序注入一批事件；遇到第一个错误即返回，之后的事件不再注入。
    fn inject_all(&mut self, events: &[DesktopInput]) -> Result<(), InputError> {
        for event in events {
            self.inject(event)?;
        }
        Ok(())
    }
}

/// 基于 **enigo 0.6** 的真实注入器（macOS / Windows / Linux）。
///
/// # 平台与权限
///
/// - **macOS**：进程需要「隐私与安全性 → 辅助功能」权限；缺失时 `Enigo::new` 返回
///   `NoPermission`，这里映射为 [`InputError::PermissionDenied`]。
///   [`EnigoInjector::new`] 使用 enigo 默认设置（`open_prompt_to_get_permissions = true`），
///   缺权限时系统会弹授权提示；不想弹提示用 [`EnigoInjector::without_prompt`]。
/// - **Windows**：经 `SendInput` 注入；目标以管理员权限运行而本进程没有时会被 UIPI 拦截。
/// - **Linux**：enigo 默认启用 `x11rb`（X11/XWayland 走 XTEST）；纯 Wayland 需要额外启用
///   enigo 的 `wayland` / `libei_*` features（本 crate 目前只启用默认 features）。
///
/// `Enigo` 在 `Drop` 时默认释放仍按住的键（`Settings::release_keys_when_dropped = true`），
/// 因此断开连接、丢弃本注入器时会做基础清理；调用方仍应尽量成对发送按下/抬起事件。
///
/// `screen_size` / `cursor_position` 是**只读查询**，不产生任何输入事件。
#[derive(Debug)]
pub struct EnigoInjector {
    enigo: Enigo,
}

impl EnigoInjector {
    /// 用 enigo 默认 [`Settings`] 创建（macOS 下缺权限时可能弹系统授权提示）。
    pub fn new() -> Result<Self, InputError> {
        Self::with_settings(&Settings::default())
    }

    /// 同 [`Self::new`]，但 macOS 下**不弹**系统权限提示（直接返回 `PermissionDenied`）。
    pub fn without_prompt() -> Result<Self, InputError> {
        let settings = Settings {
            open_prompt_to_get_permissions: false,
            ..Settings::default()
        };
        Self::with_settings(&settings)
    }

    /// 用自定义 enigo [`Settings`] 创建。
    ///
    /// 错误映射：`NewConError::NoPermission` → [`InputError::PermissionDenied`]，
    /// 其余建连错误 → [`InputError::Unavailable`]。
    pub fn with_settings(settings: &Settings) -> Result<Self, InputError> {
        match Enigo::new(settings) {
            Ok(enigo) => Ok(Self { enigo }),
            Err(enigo::NewConError::NoPermission) => Err(InputError::PermissionDenied(
                "the application does not have the permission to simulate input".into(),
            )),
            Err(error) => Err(InputError::Unavailable(error.to_string())),
        }
    }

    /// 查询**主显示器**尺寸（宽, 高，像素）。只读，不注入。
    ///
    /// 返回值可直接喂给 [`crate::map_interconnect_event`]。无显示服务器或 enigo 报告
    /// 非正尺寸时返回错误。
    pub fn screen_size(&self) -> Result<(u32, u32), InputError> {
        let (width, height) = self
            .enigo
            .main_display()
            .map_err(|error| backend_error(&error))?;
        Ok((
            display_dimension(width, "width")?,
            display_dimension(height, "height")?,
        ))
    }

    /// 查询当前鼠标位置（像素，左上为原点）。只读，不注入。
    pub fn cursor_position(&self) -> Result<(i32, i32), InputError> {
        self.enigo.location().map_err(|error| backend_error(&error))
    }
}

impl InputInjector for EnigoInjector {
    fn inject(&mut self, event: &DesktopInput) -> Result<(), InputError> {
        match event {
            DesktopInput::MouseMove { x, y } => {
                let (x, y) = absolute_coordinates(*x, *y)?;
                self.enigo
                    .move_mouse(x, y, Coordinate::Abs)
                    .map_err(|error| backend_error(&error))
            }
            DesktopInput::MouseMoveRel { dx, dy } => {
                // 相对位移：四舍五入到 i32（enigo 的 Coordinate::Rel 是相对当前光标）。
                let round = |value: f64| -> Result<i32, InputError> {
                    if !value.is_finite() {
                        return Err(InputError::Invalid("相对鼠标位移不是有限数".to_string()));
                    }
                    Ok(value
                        .round()
                        .clamp(f64::from(i32::MIN), f64::from(i32::MAX))
                        as i32)
                };
                self.enigo
                    .move_mouse(round(*dx)?, round(*dy)?, Coordinate::Rel)
                    .map_err(|error| backend_error(&error))
            }
            DesktopInput::MouseButton { button, down } => {
                let direction = if *down {
                    Direction::Press
                } else {
                    Direction::Release
                };
                self.enigo
                    .button(enigo_button(*button), direction)
                    .map_err(|error| backend_error(&error))
            }
            DesktopInput::Wheel { delta_x, delta_y } => {
                // 横向先、纵向后；enigo 约定正 length = 向下/向右。
                if *delta_x != 0 {
                    self.enigo
                        .scroll(*delta_x, Axis::Horizontal)
                        .map_err(|error| backend_error(&error))?;
                }
                if *delta_y != 0 {
                    self.enigo
                        .scroll(*delta_y, Axis::Vertical)
                        .map_err(|error| backend_error(&error))?;
                }
                Ok(())
            }
            DesktopInput::Key { key, down } => {
                let direction = if *down {
                    Direction::Press
                } else {
                    Direction::Release
                };
                self.enigo
                    .key(enigo_key(*key), direction)
                    .map_err(|error| backend_error(&error))
            }
            DesktopInput::Text { text } => {
                self.enigo.text(text).map_err(|error| backend_error(&error))
            }
        }
    }
}

/// 记录所有注入事件的测试替身。
///
/// 每条事件原样克隆进内部 `Vec`，保持调用顺序；也用于“映射 → 注入”的回放测试。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MockInjector {
    events: Vec<DesktopInput>,
}

impl MockInjector {
    /// 新建空记录器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 已记录的事件（按注入顺序）。
    pub fn events(&self) -> &[DesktopInput] {
        &self.events
    }

    /// 取出内部 `Vec`。
    pub fn into_events(self) -> Vec<DesktopInput> {
        self.events
    }

    /// 已记录的事件数。
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// 是否还没有记录任何事件。
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// 清空记录（不影响已注入的真实输入）。
    pub fn clear(&mut self) {
        self.events.clear();
    }
}

impl InputInjector for MockInjector {
    fn inject(&mut self, event: &DesktopInput) -> Result<(), InputError> {
        self.events.push(event.clone());
        Ok(())
    }
}

fn backend_error(error: &enigo::InputError) -> InputError {
    InputError::Backend(error.to_string())
}

fn display_dimension(value: i32, what: &str) -> Result<u32, InputError> {
    match u32::try_from(value) {
        Ok(size) if size > 0 => Ok(size),
        _ => Err(InputError::Backend(format!(
            "enigo reported an invalid main display {what}: {value}"
        ))),
    }
}

/// 把 f64 像素坐标转成 enigo 的 `i32` 绝对坐标：四舍五入、饱和到 `i32` 范围；
/// 非有限值（NaN/±∞）直接拒绝。
fn absolute_coordinates(x: f64, y: f64) -> Result<(i32, i32), InputError> {
    if !x.is_finite() || !y.is_finite() {
        return Err(InputError::Invalid(format!(
            "mouse coordinates must be finite (got x={x}, y={y})"
        )));
    }
    let to_i32 = |value: f64| {
        value
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    };
    Ok((to_i32(x), to_i32(y)))
}

fn enigo_button(button: MouseButton) -> EnigoButton {
    match button {
        MouseButton::Left => EnigoButton::Left,
        MouseButton::Right => EnigoButton::Right,
        MouseButton::Middle => EnigoButton::Middle,
    }
}

fn enigo_key(key: NamedKey) -> EnigoKey {
    match key {
        NamedKey::Enter => EnigoKey::Return,
        NamedKey::Esc => EnigoKey::Escape,
        NamedKey::Tab => EnigoKey::Tab,
        NamedKey::Backspace => EnigoKey::Backspace,
        NamedKey::Delete => EnigoKey::Delete,
        NamedKey::Space => EnigoKey::Space,
        NamedKey::ArrowUp => EnigoKey::UpArrow,
        NamedKey::ArrowDown => EnigoKey::DownArrow,
        NamedKey::ArrowLeft => EnigoKey::LeftArrow,
        NamedKey::ArrowRight => EnigoKey::RightArrow,
        NamedKey::Home => EnigoKey::Home,
        NamedKey::End => EnigoKey::End,
        NamedKey::PageUp => EnigoKey::PageUp,
        NamedKey::PageDown => EnigoKey::PageDown,
        NamedKey::Ctrl => EnigoKey::Control,
        NamedKey::Alt => EnigoKey::Alt,
        NamedKey::Shift => EnigoKey::Shift,
        NamedKey::Meta => EnigoKey::Meta,
        NamedKey::VolumeUp => EnigoKey::VolumeUp,
        NamedKey::VolumeDown => EnigoKey::VolumeDown,
        NamedKey::VolumeMute => EnigoKey::VolumeMute,
        NamedKey::MediaPlayPause => EnigoKey::MediaPlayPause,
        NamedKey::MediaNextTrack => EnigoKey::MediaNextTrack,
        NamedKey::MediaPrevTrack => EnigoKey::MediaPrevTrack,
        NamedKey::Char(character) => EnigoKey::Unicode(character),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping::map_interconnect_event;
    use sglink_interconnect::channel::InputEvent;

    #[test]
    fn mock_injector_records_in_order_and_supports_clear() {
        let events = vec![
            DesktopInput::MouseMove { x: 1.0, y: 2.0 },
            DesktopInput::MouseButton {
                button: MouseButton::Left,
                down: true,
            },
            DesktopInput::MouseButton {
                button: MouseButton::Left,
                down: false,
            },
            DesktopInput::Text {
                text: "你好".into(),
            },
        ];
        let mut mock = MockInjector::new();
        assert!(mock.is_empty());
        assert_eq!(mock.len(), 0);

        mock.inject_all(&events).unwrap();
        assert_eq!(mock.len(), 4);
        assert_eq!(mock.events(), events.as_slice());

        mock.inject(&DesktopInput::Wheel {
            delta_x: 0,
            delta_y: 1,
        })
        .unwrap();
        assert_eq!(
            mock.events().last(),
            Some(&DesktopInput::Wheel {
                delta_x: 0,
                delta_y: 1
            })
        );

        let recorded = mock.clone().into_events();
        assert_eq!(recorded.len(), 5);

        mock.clear();
        assert!(mock.is_empty());
        assert_eq!(MockInjector::new(), mock);
    }

    #[test]
    fn mapped_events_replay_through_mock_in_order() {
        let events = map_interconnect_event(&InputEvent::Tap { x: 0.5, y: 0.5 }, 200, 100);
        let mut mock = MockInjector::new();
        mock.inject_all(&events).unwrap();
        assert_eq!(mock.events(), events.as_slice());
        assert_eq!(
            mock.events(),
            [
                DesktopInput::MouseMove { x: 100.0, y: 50.0 },
                DesktopInput::MouseButton {
                    button: MouseButton::Left,
                    down: true
                },
                DesktopInput::MouseButton {
                    button: MouseButton::Left,
                    down: false
                },
            ]
        );
    }

    /// 只用于验证 `inject_all` 的“遇错即停、不回滚”语义。
    struct FailAfter {
        seen: Vec<DesktopInput>,
        limit: usize,
    }

    impl InputInjector for FailAfter {
        fn inject(&mut self, event: &DesktopInput) -> Result<(), InputError> {
            if self.seen.len() >= self.limit {
                return Err(InputError::Backend("synthetic failure".into()));
            }
            self.seen.push(event.clone());
            Ok(())
        }
    }

    #[test]
    fn inject_all_stops_at_first_error_without_rollback() {
        let events = [
            DesktopInput::MouseMove { x: 0.0, y: 0.0 },
            DesktopInput::Wheel {
                delta_x: 0,
                delta_y: -1,
            },
            DesktopInput::Text {
                text: "never".into(),
            },
        ];
        let mut injector = FailAfter {
            seen: Vec::new(),
            limit: 2,
        };
        let error = injector.inject_all(&events).unwrap_err();
        assert_eq!(error, InputError::Backend("synthetic failure".into()));
        assert_eq!(injector.seen, events[..2]);
    }

    #[test]
    fn absolute_coordinates_round_and_saturate() {
        assert_eq!(absolute_coordinates(10.4, 10.5).unwrap(), (10, 11));
        assert_eq!(absolute_coordinates(-10.5, 0.0).unwrap(), (-11, 0));
        assert_eq!(
            absolute_coordinates(1e300, -1e300).unwrap(),
            (i32::MAX, i32::MIN)
        );
    }

    #[test]
    fn absolute_coordinates_reject_non_finite() {
        for (x, y) in [
            (f64::NAN, 0.0),
            (0.0, f64::NAN),
            (f64::INFINITY, 0.0),
            (0.0, f64::NEG_INFINITY),
        ] {
            let error = absolute_coordinates(x, y).unwrap_err();
            assert!(
                matches!(error, InputError::Invalid(_)),
                "expected Invalid, got {error:?}"
            );
        }
    }

    #[test]
    fn buttons_convert_to_enigo_buttons() {
        assert_eq!(enigo_button(MouseButton::Left), EnigoButton::Left);
        assert_eq!(enigo_button(MouseButton::Right), EnigoButton::Right);
        assert_eq!(enigo_button(MouseButton::Middle), EnigoButton::Middle);
    }

    #[test]
    fn named_keys_convert_to_enigo_keys() {
        let cases = [
            (NamedKey::Enter, EnigoKey::Return),
            (NamedKey::Esc, EnigoKey::Escape),
            (NamedKey::Tab, EnigoKey::Tab),
            (NamedKey::Backspace, EnigoKey::Backspace),
            (NamedKey::Delete, EnigoKey::Delete),
            (NamedKey::Space, EnigoKey::Space),
            (NamedKey::ArrowUp, EnigoKey::UpArrow),
            (NamedKey::ArrowDown, EnigoKey::DownArrow),
            (NamedKey::ArrowLeft, EnigoKey::LeftArrow),
            (NamedKey::ArrowRight, EnigoKey::RightArrow),
            (NamedKey::Home, EnigoKey::Home),
            (NamedKey::End, EnigoKey::End),
            (NamedKey::PageUp, EnigoKey::PageUp),
            (NamedKey::PageDown, EnigoKey::PageDown),
            (NamedKey::Ctrl, EnigoKey::Control),
            (NamedKey::Alt, EnigoKey::Alt),
            (NamedKey::Shift, EnigoKey::Shift),
            (NamedKey::Meta, EnigoKey::Meta),
            (NamedKey::VolumeUp, EnigoKey::VolumeUp),
            (NamedKey::VolumeDown, EnigoKey::VolumeDown),
            (NamedKey::VolumeMute, EnigoKey::VolumeMute),
            (NamedKey::MediaPlayPause, EnigoKey::MediaPlayPause),
            (NamedKey::MediaNextTrack, EnigoKey::MediaNextTrack),
            (NamedKey::MediaPrevTrack, EnigoKey::MediaPrevTrack),
            (NamedKey::Char('a'), EnigoKey::Unicode('a')),
            (NamedKey::Char('世'), EnigoKey::Unicode('世')),
        ];
        for (ours, theirs) in cases {
            assert_eq!(enigo_key(ours), theirs, "conversion for {ours:?}");
        }
    }

    /// 真实 enigo 构造 + **只读查询** smoke（不注入任何事件）。
    ///
    /// 默认 `cargo test` 不会运行（`#[ignore]`）；需要桌面会话时手动：
    /// `cargo test -p sglink-input -- --ignored`。
    /// macOS 缺辅助功能权限时 `new()` 可能弹系统授权提示；无权限/无显示环境会打印
    /// SKIP 而不是失败（见 README）。
    #[test]
    #[ignore = "real desktop smoke: needs a display server and (on macOS) Accessibility permission; run with --ignored"]
    fn enigo_new_and_query_smoke() {
        match EnigoInjector::new() {
            Ok(injector) => {
                let (width, height) = injector.screen_size().expect("query main display");
                assert!(width > 0 && height > 0, "display size {width}x{height}");
                let (x, y) = injector.cursor_position().expect("query cursor");
                eprintln!("enigo smoke OK: display={width}x{height}, cursor=({x},{y})");
            }
            Err(InputError::PermissionDenied(reason)) => {
                eprintln!("enigo smoke SKIP (no Accessibility permission): {reason}");
            }
            Err(InputError::Unavailable(reason)) => {
                eprintln!("enigo smoke SKIP (no usable display/backend): {reason}");
            }
            Err(other) => panic!("unexpected enigo construction error: {other:?}"),
        }
    }
}
