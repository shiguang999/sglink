# sglink-input（WP7k）

SgLink 桌面输入：**桌面输入模型 + 真实注入（enigo 0.6）+ 手机 `InputEvent` 映射**。

- 归属：实施计划 v8 · §15 S5 · **WP7k**；只做桌面端（macOS / Windows / Linux）。Android
  控制端（Accessibility 注入）与 UI 接线不在本 crate 范围。
- 依赖：`enigo = "0.6.1"`（MIT，crates.io；未复制其源码，无需 third_party 登记）、
  `serde`、`thiserror`、`sglink-interconnect`（`channel::InputEvent`）。
- 许可：AGPL-3.0-or-later。

## 文件

| 文件 | 内容 |
|---|---|
| `src/model.rs` | [`DesktopInput`]、`MouseButton`、`NamedKey`（serde 序列化，含 wire-shape 测试） |
| `src/injector.rs` | `InputInjector` trait、`EnigoInjector`（enigo 0.6 适配）、`MockInjector`、enigo 键/按钮转换 |
| `src/mapping.rs` | `map_interconnect_event`、`android_keycode_to_named_key`、`android::*` keycode 常量、`SWIPE_STEPS` |
| `src/error.rs` | `InputError`（`PermissionDenied` / `Unavailable` / `Backend` / `Invalid`） |
| `src/lib.rs` | crate 文档、re-export、doctest（映射→Mock 回放；真实注入 `no_run` 示例） |
| `examples/enigo_smoke.rs` | 只读 enigo smoke（建连 + 查询显示器/光标，**不注入**） |

## 模型（`model.rs`）

`DesktopInput` 用内部标签 `type`（`snake_case`）的 JSON 形状，serde 往返测试锁定：

```json
{"type":"mouse_move","x":960.0,"y":540.0}
{"type":"mouse_button","button":"left","down":true}
{"type":"wheel","delta_x":0,"delta_y":-3}
{"type":"key","key":"enter","down":true}
{"type":"key","key":{"char":"a"},"down":true}
{"type":"text","text":"hello 世界 🎉"}
```

| 变体 | 语义 |
|---|---|
| `MouseMove { x: f64, y: f64 }` | **绝对屏幕像素**，原点左上、x 向右、y 向下。注入时四舍五入到 `i32` 并饱和到 `i32` 范围；`NaN`/±∞ → `InputError::Invalid` |
| `MouseButton { button, down }` | `button ∈ {Left, Right, Middle}`；`down: true` 按下、`false` 抬起 |
| `Wheel { delta_x: i32, delta_y: i32 }` | `delta_x` 正 → 向右滚；`delta_y` 正 → 向下滚。单位是 enigo 的 scroll 长度（一次 15° 刻度，具体行数由系统滚动设置决定），**不是像素**；0 轴跳过，双 0 不产生事件；注入顺序先横后纵 |
| `Key { key: NamedKey, down: bool }` | 语义键按下/抬起。**有状态**：修饰键按下后必须显式发抬起事件 |
| `Text { text: String }` | Unicode 文本（中文/表情可用，按系统输入法/布局注入；不能用于快捷键） |

`NamedKey`（非字符变体 `snake_case` 序列化）：

- 编辑/导航：`Enter`、`Esc`、`Tab`、`Backspace`、`Delete`、`Space`、`ArrowUp/Down/Left/Right`、
  `Home`、`End`、`PageUp`、`PageDown`
- 修饰键：`Ctrl`、`Alt`、`Shift`、`Meta`（macOS Command / Windows 徽标 / Linux Super）
- 音量/媒体：`VolumeUp`、`VolumeDown`、`VolumeMute`、`MediaPlayPause`、`MediaNextTrack`、
  `MediaPrevTrack`
- `Char(char)`：任意 Unicode 字符，走 enigo `Key::Unicode`（单字符/快捷键用；连续文本用 `Text`）

未包含的功能键（F1–F12）与字母/数字键不在此模型中：需要它们时 controller 可直接构造
`DesktopInput::Key { key: NamedKey::Char('a'), .. }` 或扩展 `NamedKey`。

## 注入 API（`injector.rs`）

```rust
pub trait InputInjector {
    fn inject(&mut self, event: &DesktopInput) -> Result<(), InputError>;
    fn inject_all(&mut self, events: &[DesktopInput]) -> Result<(), InputError> { /* 顺序注入，遇错即停，不回滚 */ }
}
```

```rust
pub struct EnigoInjector { /* enigo::Enigo */ }
impl EnigoInjector {
    pub fn new() -> Result<Self, InputError>;             // enigo 默认 Settings（macOS 缺权限可能弹授权提示）
    pub fn without_prompt() -> Result<Self, InputError>;  // 同上但 open_prompt_to_get_permissions=false
    pub fn with_settings(settings: &Settings) -> Result<Self, InputError>;
    pub fn screen_size(&self) -> Result<(u32, u32), InputError>;   // 只读：主显示器像素尺寸
    pub fn cursor_position(&self) -> Result<(i32, i32), InputError>; // 只读：当前光标
}
```

`EnigoInjector::inject` 到 enigo 0.6.1 的映射：

| `DesktopInput` | enigo 调用 |
|---|---|
| `MouseMove` | `move_mouse(x, y, Coordinate::Abs)` |
| `MouseButton` | `button(Button::{Left,Right,Middle}, Direction::{Press,Release})` |
| `Wheel` | `scroll(delta_x, Axis::Horizontal)` 然后 `scroll(delta_y, Axis::Vertical)` |
| `Key` | `key(Key::{Return,Escape,UpArrow,…,Control,Alt,Shift,Meta,Volume*,Media*}, Direction::{Press,Release})`；`Char(c)` → `Key::Unicode(c)` |
| `Text` | `text(text)` |

`with_settings` 的错误分类：`NewConError::NoPermission` → `InputError::PermissionDenied`，
其余建连错误 → `InputError::Unavailable`；注入时 enigo 的 `InputError` → `InputError::Backend`。

`MockInjector` 把每条事件原样克隆进 `Vec<DesktopInput>`：`events()` / `into_events()` /
`len()` / `is_empty()` / `clear()`，用于映射→注入顺序回放测试。

## `InputEvent` → `DesktopInput` 映射（`mapping.rs`）

`map_interconnect_event(event: &InputEvent, screen_w: u32, screen_h: u32) -> Vec<DesktopInput>`：

```text
pixel = round(clamp(normalized, 0.0, 1.0) * (extent - 1))   // extent = screen_w 或 screen_h
```

`0.0 → 0`、`1.0 → extent - 1`（最后一个像素）；越界 clamp；NaN 当 0；`screen_w`/`screen_h`
为 0 时 Tap/Swipe 返回**空 Vec**（不 panic、不注入），Key/Text 仍正常映射。像素结果按 `i32`
饱和（尺寸 > `i32::MAX` 时不会溢出）。

| `InputEvent` | 输出序列 |
|---|---|
| `Tap { x, y }` | `MouseMove(px, py)` → `MouseButton(Left, true)` → `MouseButton(Left, false)`（共 3 条） |
| `Swipe { from_x, from_y, to_x, to_y, duration_ms }` | `MouseMove(from)` → `Left down` → 像素空间线性插值的 `SWIPE_STEPS = 8` 个 `MouseMove`（第 8 个恰为 `to`）→ `Left up`（共 11 条；`from == to` 时也保持该结构） |
| `Key { code, down }` | `android_keycode_to_named_key(code)` 命中 → `Key { key, down }`；未知码 → 空 Vec（忽略） |
| `Text { text }` | 原样透传为 `Text { text }`（含空串与 Unicode） |

`Swipe::duration_ms` **当前被忽略**：`DesktopInput` 没有时序字段、enigo 是同步注入；如需限速，
调用方按时间拆分/节流。`Swipe` 中间点数固定，与时长无关。

### Android keycode 映射（`android_keycode_to_named_key`）

| Android keycode（`android::*` 常量） | `NamedKey` |
|---|---|
| `HOME(3)`、`MOVE_HOME(122)` | `Home` |
| `BACK(4)`、`ESCAPE(111)` | `Esc`（BACK → Esc） |
| `DPAD_UP(19)` / `DPAD_DOWN(20)` / `DPAD_LEFT(21)` / `DPAD_RIGHT(22)` | `ArrowUp` / `ArrowDown` / `ArrowLeft` / `ArrowRight` |
| `DPAD_CENTER(23)`、`ENTER(66)` | `Enter` |
| `VOLUME_UP(24)` / `VOLUME_DOWN(25)` / `MUTE(91)` / `VOLUME_MUTE(164)` | `VolumeUp` / `VolumeDown` / `VolumeMute` |
| `ALT_LEFT(57)` / `ALT_RIGHT(58)` | `Alt` |
| `SHIFT_LEFT(59)` / `SHIFT_RIGHT(60)` | `Shift` |
| `TAB(61)` / `SPACE(62)` | `Tab` / `Space` |
| `DEL(67)` | `Backspace` |
| `MEDIA_PLAY_PAUSE(85)` / `MEDIA_NEXT(87)` / `MEDIA_PREVIOUS(88)` | `MediaPlayPause` / `MediaNextTrack` / `MediaPrevTrack` |
| `PAGE_UP(92)` / `PAGE_DOWN(93)` | `PageUp` / `PageDown` |
| `FORWARD_DEL(112)` | `Delete` |
| `CTRL_LEFT(113)` / `CTRL_RIGHT(114)` | `Ctrl` |
| `META_LEFT(117)` / `META_RIGHT(118)` | `Meta` |
| `MOVE_END(123)` | `End` |

未映射（返回 `None` 并忽略）：`POWER(26)`（避免误关机）、`MENU(82)`、`SEARCH(84)`、
`MEDIA_STOP(86)`、`MEDIA_REWIND(89)`、`MEDIA_FAST_FORWARD(90)`、字母/数字键（文本走
`InputEvent::Text`）等。表是**封闭**的：`0..=1000` 中只有上表列出的 keycode 会命中（有测试）。

示例（`Tap { x: 0.5, y: 0.25 }`，1920×1080）：

```text
MouseMove { x: 960.0, y: 270.0 }
MouseButton { button: Left, down: true }
MouseButton { button: Left, down: false }
```

## 平台与权限

- **macOS**：需要「系统设置 → 隐私与安全性 → 辅助功能」授权（给运行进程/终端）。缺权限时
  `Enigo::new` 返回 `NoPermission` → `InputError::PermissionDenied`。`new()` 使用 enigo 默认
  `open_prompt_to_get_permissions = true`，可能弹系统授权提示；`without_prompt()` 不弹、直接
  返回 `PermissionDenied`。授权后重新运行即可。**屏幕录制权限不归本 crate 管**（采集用）。
- **Windows**：enigo 经 `SendInput` 注入。目标程序以管理员权限运行而本进程不是时会被 UIPI
  拦截（enigo 报错 → `InputError::Backend`）；可让两端权限级别一致。
- **Linux**：enigo 默认 feature `x11rb`（X11 / XWayland 走 XTEST）。纯 Wayland 会话需要额外
  启用 enigo 的 `wayland` 或 `libei_*` features（本 crate 目前**未启用**，纯 Wayland 下建连
  会失败/不可用）。
- 断开/清理：enigo 默认 `release_keys_when_dropped = true`，`EnigoInjector` 被 drop 时会释放
  仍按住的键（尽力而为）；调用方仍应成对发送按下/抬起。当前没有单独的 `release_all` API。
- 本 crate 只在 macOS 上编译/测试过；Windows/Linux 走 enigo 同一 API，**未在真机验证**。

## 测试与验证

```sh
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test -p sglink-input
cargo clippy -p sglink-input --all-targets -- -D warnings
cargo fmt -p sglink-input -- --check
cargo run -p sglink-input --example enigo_smoke          # 只读建连 smoke，不注入
cargo test -p sglink-input -- --ignored                  # 真实 enigo 构造 + 只读查询（可能弹 macOS 授权提示）
```

覆盖（24 个单测 + 3 个 doctest，1 个 `#[ignore]` smoke）：

- **模型**：所有 `DesktopInput`/`MouseButton`/`NamedKey` 变体 serde JSON 往返；wire shape 断言；
  从 controller 的纯 JSON 反序列化；未知 tag/变体/缺字段被拒绝。
- **映射**：Tap（3 条、末像素、1×1 屏）、clamp/NaN/±∞、零宽高（仅跳过指针事件）、Swipe
  （11 条固定序列、精确插值点、端点 clamp 且在界内、from==to、时长被忽略、宽屏水平插值）、
  Text（Unicode/空串/换行）、Android keycode 全表（down 保持）、未知码忽略、封闭表计数。
- **注入层**：Mock 记录顺序/清空/回放、`inject_all` 遇错即停不回滚、坐标四舍五入/饱和/非有限
  拒绝、按钮与全部 `NamedKey` → enigo 类型转换。
- **真实 smoke**：`#[ignore]` 的 `enigo_new_and_query_smoke` 调 `EnigoInjector::new()`，成功则
  断言 `screen_size() > 0` 并查询光标；`PermissionDenied`/`Unavailable` 打印 `SKIP` 而非失败。
  **不会注入任何事件。**

本机（macOS，2026-12-25）实测记录：

- `cargo test -p sglink-input`：**24 passed, 0 failed, 1 ignored**；doctests **3 passed**。
- `cargo clippy -p sglink-input --all-targets -- -D warnings`：干净；`cargo fmt --check`：干净。
- `cargo run -p sglink-input --example enigo_smoke`：退出 0，输出
  `SKIP: no input permission (grant Accessibility on macOS): the application does not have the permission to simulate input`。
- `cargo test -p sglink-input -- --ignored --nocapture`：`enigo smoke SKIP (no Accessibility
  permission)`（`EnigoInjector::new()` 返回 `PermissionDenied`，非崩溃）。
- 结论：**构造/权限错误路径已验证；真实注入（移动鼠标/按键）未验证**——本机未授予辅助功能
  权限，故未执行任何真实注入。授权后可用 example / ignored smoke 验证建连与只读查询；
  不要用单元测试实际点击桌面。

## 遗留与边界

- **真实注入未在本机验证**（缺 macOS 辅助功能权限）；只验证了 enigo 构造失败路径与只读查询
  的未授权分支。`inject` 的 enigo 调用路径仅通过类型转换单测 + 代码走查确认。
- `Swipe::duration_ms` 未实现节流/时序；无按键重复（长按 repeat）、无双击连击时序、无拖拽锁。
- 仅支持主显示器绝对坐标，无多显示器/负坐标（虚拟桌面左上为负）映射；`screen_size` 即主屏。
- `Wheel` 是 enigo 的行/刻度单位而非像素；未启用 macOS `smooth_scroll`（需 enigo
  `platform_specific` feature）。
- `NamedKey` 不含 F1–F12、字母数字键（见上）；Android 表中未列出的码被忽略，无“未知键”错误
  事件回传。
- 修饰键由调用方对账；仅依赖 enigo Drop 释放仍按住的键，无跨断开的显式 `release_all`。
- Linux 仅 X11/XWayland 可用；Windows/Linux 无真机测试证据。Wayland 需另开 enigo features。
- 未加 `map_interconnect_event_at_origin` 之类的辅助函数（当前需求由 `screen_w`/`screen_h`
  版本覆盖）；若后续采集帧与桌面像素有 DPI 缩放差异，应由调用方传入换算后的像素尺寸。
- 加 `enigo` 依赖时 `cargo` 自动更新了 workspace `Cargo.lock`（本 crate 之外唯一的改动）。
