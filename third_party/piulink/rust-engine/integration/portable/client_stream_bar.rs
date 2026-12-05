use crate::windows_bridge_policy::display_menu_payload;
use std::{
    cell::Cell,
    ffi::c_void,
    ptr::null_mut,
    slice,
    sync::atomic::{AtomicI32, Ordering::Relaxed},
    sync::Mutex,
};

const WIDTH: i32 = 316;
const HEIGHT: i32 = 42;
const BUTTONS: [(i32, i32, &str, &str); 2] = [
    (85, 206, "Stream controls", "串流控制"),
    (212, 308, "Disconnect", "断开串流"),
];
const SIZE_EDGES: [i32; 4] = [1280, 1920, 2560, 3840];
const FRAME_RATES: [i32; 7] = [24, 30, 45, 60, 90, 120, 144];
const BITRATES: [i32; 10] = [
    2000, 5000, 8000, 10000, 15000, 20000, 35000, 50000, 80000, 100000,
];

const TOGGLE_FULLSCREEN: i32 = 1;
const TOGGLE_STATS: i32 = 2;
const TOGGLE_MUTE: i32 = 3;
const MINIMIZE: i32 = 4;
const TOGGLE_CURSOR: i32 = 5;
const DISPLAY_MODE: i32 = 6;
const BITRATE: i32 = 7;
const DISCONNECT: i32 = 8;
const TOGGLE_MICROPHONE: i32 = 9;
pub(crate) const TOGGLE_COMPACT: i32 = 10;
const COMPACT_MENU_ITEM: usize = 43;

const DISPLAY_PENDING: i32 = 1;
const DISPLAY_APPLIED: i32 = 2;
const DISPLAY_FAILED: i32 = 3;
const REFRESH_DISPLAY_MENU: i32 = -1;
const FIRST_DISPLAY_TOKEN: i32 = 1000;
const MAX_DISPLAY_ITEMS: usize = 128;
const MAX_DISPLAY_TITLE_BYTES: usize = 160;
static DISPLAY_REQUEST: AtomicI32 = AtomicI32::new(0);
static DISPLAY_STATUS: AtomicI32 = AtomicI32::new(0);
static DISPLAY_ITEMS: Mutex<Vec<DisplayItem>> = Mutex::new(Vec::new());

#[derive(Clone, Debug, Eq, PartialEq)]
struct DisplayItem {
    token: i32,
    desktop: bool,
    current: bool,
    title: String,
}

fn parse_display_items(payload: &[u8]) -> Option<Vec<DisplayItem>> {
    let mut items = Vec::new();
    if payload.is_empty() {
        return Some(items);
    }
    for row in std::str::from_utf8(payload).ok()?.split(';') {
        let [token, kind, current, title] = row.split(',').collect::<Vec<_>>().try_into().ok()?;
        let token: i32 = token.parse().ok()?;
        if token < FIRST_DISPLAY_TOKEN
            || items.len() >= MAX_DISPLAY_ITEMS
            || items.iter().any(|item: &DisplayItem| item.token == token)
            || title.is_empty()
            || title.len() > MAX_DISPLAY_TITLE_BYTES * 2
            || title.len() % 2 != 0
            || !title.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        let bytes = (0..title.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&title[index..index + 2], 16).ok())
            .collect::<Option<Vec<_>>>()?;
        let title = String::from_utf8(bytes).ok()?;
        if title.trim().is_empty() || title.chars().any(char::is_control) {
            return None;
        }
        items.push(DisplayItem {
            token,
            desktop: match kind {
                "1" => false,
                "2" => true,
                _ => return None,
            },
            current: match current {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            title,
        });
    }
    Some(items)
}

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct BitmapInfo {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits_per_pixel: u16,
    compression: u32,
    image_size: u32,
    horizontal_resolution: i32,
    vertical_resolution: i32,
    colors_used: u32,
    important_colors: u32,
    first_color: u32,
}

type Handle = *mut c_void;
type MenuTick = unsafe extern "C" fn(*mut c_void) -> bool;
type TimerProc = unsafe extern "system" fn(Handle, u32, usize, u32);

thread_local! {
    static MENU_TICK: Cell<Option<(MenuTick, *mut c_void)>> = const { Cell::new(None) };
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn CreateDIBSection(
        dc: Handle,
        info: *const BitmapInfo,
        usage: u32,
        pixels: *mut *mut c_void,
        section: Handle,
        offset: u32,
    ) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn GetStockObject(index: i32) -> Handle;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn SetTextColor(dc: Handle, color: u32) -> u32;
    fn GdiFlush() -> i32;
    fn DeleteObject(object: Handle) -> i32;
    fn DeleteDC(dc: Handle) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn DrawTextW(dc: Handle, text: *const u16, count: i32, rect: *mut Rect, format: u32) -> i32;
    fn CreatePopupMenu() -> Handle;
    fn DestroyMenu(menu: Handle) -> i32;
    fn AppendMenuW(menu: Handle, flags: u32, item: usize, text: *const u16) -> i32;
    fn TrackPopupMenuEx(
        menu: Handle,
        flags: u32,
        x: i32,
        y: i32,
        window: Handle,
        params: Handle,
    ) -> u32;
    fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
    fn ClientToScreen(window: Handle, point: *mut Point) -> i32;
    fn SetForegroundWindow(window: Handle) -> i32;
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn SetTimer(window: Handle, id: usize, interval_ms: u32, callback: Option<TimerProc>) -> usize;
    fn KillTimer(window: Handle, id: usize) -> i32;
    fn EndMenu() -> i32;
}

unsafe extern "system" fn menu_timer_tick(_: Handle, _: u32, _: usize, _: u32) {
    if let Some((tick, context)) = MENU_TICK.get() {
        if !tick(context) {
            EndMenu();
        }
    }
}

struct Menu(Handle);

impl Menu {
    fn new() -> Option<Self> {
        let handle = unsafe { CreatePopupMenu() };
        (!handle.is_null()).then_some(Self(handle))
    }

    fn append(&self, flags: u32, item: usize, text: &str) -> bool {
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe { AppendMenuW(self.0, flags, item, text.as_ptr()) != 0 }
    }

    fn submenu(&self, menu: Self, label: &str) {
        // The parent owns an attached submenu and will destroy it.
        if self.append(0x10, menu.0 as usize, label) {
            std::mem::forget(menu);
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        unsafe { DestroyMenu(self.0) };
    }
}

#[repr(C)]
pub struct MenuState {
    pub(crate) chinese: bool,
    pub(crate) fullscreen: bool,
    pub(crate) stats: bool,
    pub(crate) muted: bool,
    pub(crate) local_cursor_available: bool,
    pub(crate) live_display: bool,
    pub(crate) ceiling_kbps: i32,
    pub(crate) requested_kbps: i32,
    pub(crate) applied_kbps: i32,
    pub(crate) can_restore_auto: bool,
    pub(crate) auto_active: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct MenuAction {
    pub(crate) kind: i32,
    pub(crate) value: i32,
}

fn menu_action(id: usize) -> MenuAction {
    let (kind, value) = match id {
        1..=5 => (id as i32, 0),
        8 => (DISCONNECT, 0),
        9 => (TOGGLE_MICROPHONE, 0),
        10..=13 => (DISPLAY_MODE, -SIZE_EDGES[id - 10]),
        20..=26 => (DISPLAY_MODE, FRAME_RATES[id - 20]),
        30 => (BITRATE, 0),
        31..=40 => (BITRATE, BITRATES[id - 31]),
        41 => (BITRATE, -1),
        42 => (DISPLAY_MODE, REFRESH_DISPLAY_MENU),
        COMPACT_MENU_ITEM => (TOGGLE_COMPACT, 0),
        id if (FIRST_DISPLAY_TOKEN as usize..=i32::MAX as usize).contains(&id) => {
            (DISPLAY_MODE, id as i32)
        }
        _ => return MenuAction::default(),
    };
    MenuAction { kind, value }
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_reset() {
    DISPLAY_REQUEST.store(0, Relaxed);
    DISPLAY_STATUS.store(0, Relaxed);
    DISPLAY_ITEMS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

/// Installs one complete snapshot from the owner of the local engine pipe.
/// `data` must point to a readable buffer of `len` bytes for this call.
#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_display_menu_update(data: *const u8, len: usize) -> bool {
    if data.is_null() || len == 0 || len > 65_536 {
        return false;
    }
    let Some(items) =
        display_menu_payload(slice::from_raw_parts(data, len)).and_then(parse_display_items)
    else {
        return false;
    };
    *DISPLAY_ITEMS
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = items;
    true
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_queue(value: i32) {
    if (SIZE_EDGES.iter().any(|&edge| value == -edge)
        || FRAME_RATES.contains(&value)
        || value == REFRESH_DISPLAY_MENU
        || value >= FIRST_DISPLAY_TOKEN)
        && DISPLAY_STATUS.swap(DISPLAY_PENDING, Relaxed) != DISPLAY_PENDING
    {
        DISPLAY_REQUEST.store(value, Relaxed);
    }
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_take() -> i32 {
    DISPLAY_REQUEST.swap(0, Relaxed)
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_finish(applied: bool) -> bool {
    DISPLAY_STATUS
        .compare_exchange(
            DISPLAY_PENDING,
            if applied {
                DISPLAY_APPLIED
            } else {
                DISPLAY_FAILED
            },
            Relaxed,
            Relaxed,
        )
        .is_ok()
}

/// Opens the native menu on the stream window thread. The window handle must
/// remain valid for the duration of the menu, and state must be readable.
/// A supplied callback and its context must remain valid until this call returns.
#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_menu_show(
    window: Handle,
    state: *const MenuState,
    tick: Option<MenuTick>,
    context: *mut c_void,
) -> MenuAction {
    show_menu(window, state, tick, context, None, None, None)
}

pub(crate) struct MicrophoneMenu<'a> {
    pub enabled: bool,
    pub waiting: bool,
    pub detail: &'a str,
}

pub(crate) unsafe fn native_menu(
    window: Handle,
    state: &MenuState,
    anchor: (i32, i32),
    microphone: Option<MicrophoneMenu<'_>>,
    compact: Option<bool>,
) -> MenuAction {
    show_menu(
        window,
        state,
        None,
        null_mut(),
        Some(anchor),
        microphone,
        compact,
    )
}

unsafe fn show_menu(
    window: Handle,
    state: *const MenuState,
    tick: Option<MenuTick>,
    context: *mut c_void,
    anchor: Option<(i32, i32)>,
    microphone: Option<MicrophoneMenu<'_>>,
    compact: Option<bool>,
) -> MenuAction {
    let (Some(state), Some(menu)) = (state.as_ref(), Menu::new()) else {
        return MenuAction::default();
    };
    const DISABLED: u32 = 1;
    const CHECKED: u32 = 8;
    const SEPARATOR: u32 = 0x800;
    let local = |en, zh| if state.chinese { zh } else { en };
    let checked = |active| if active { CHECKED } else { 0 };
    let desktop_status = DISPLAY_STATUS.load(Relaxed);
    if state.live_display {
        let disabled = if desktop_status == DISPLAY_PENDING {
            DISABLED
        } else {
            0
        };
        if let (Some(sizes), Some(rates)) = (Menu::new(), Menu::new()) {
            for (index, edge) in SIZE_EDGES.iter().enumerate() {
                sizes.append(
                    disabled,
                    10 + index,
                    &format!("{edge} px {}", local("long edge", "长边")),
                );
            }
            for (index, rate) in FRAME_RATES.iter().enumerate() {
                rates.append(disabled, 20 + index, &format!("{rate} FPS"));
            }
            menu.submenu(sizes, local("Stream resolution", "串流分辨率"));
            menu.submenu(rates, local("Frame rate", "帧率"));
        }
        let items = DISPLAY_ITEMS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        for (is_desktop, label) in [
            (false, local("Capture display", "切换显示器")),
            (true, local("Host desktop resolution", "主机桌面分辨率")),
        ] {
            if !items.iter().any(|item| item.desktop == is_desktop) {
                continue;
            }
            if let Some(choices) = Menu::new() {
                for item in items.iter().filter(|item| item.desktop == is_desktop) {
                    let flags = if item.current {
                        CHECKED | DISABLED
                    } else {
                        disabled
                    };
                    choices.append(flags, item.token as usize, &item.title.replace('&', "&&"));
                }
                menu.submenu(choices, label);
            }
        }
        menu.append(disabled, 42, local("Refresh displays", "刷新显示器列表"));
        let status = match desktop_status {
            DISPLAY_PENDING => local("Applying display settings…", "正在应用显示设置…"),
            DISPLAY_APPLIED => local("Display settings confirmed by host", "主机已确认显示设置"),
            DISPLAY_FAILED => local(
                "Host could not confirm the display change",
                "主机未确认显示设置变更",
            ),
            _ => "",
        };
        if !status.is_empty() {
            menu.append(DISABLED, 0, status);
        }
    }
    if state.ceiling_kbps >= 500 {
        if let Some(quality) = Menu::new() {
            if state.can_restore_auto {
                quality.append(checked(state.auto_active), 30, local("Automatic", "自动"));
                quality.append(SEPARATOR, 0, "");
            }
            for (index, rate) in BITRATES
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, rate)| *rate < state.ceiling_kbps)
            {
                quality.append(
                    checked(!state.auto_active && state.applied_kbps == rate),
                    31 + index,
                    &format!("{} Mbps", rate / 1000),
                );
            }
            quality.append(
                checked(!state.auto_active && state.applied_kbps == state.ceiling_kbps),
                41,
                &format!(
                    "{} ({:.1} Mbps)",
                    local("Session maximum", "会话上限"),
                    f64::from(state.ceiling_kbps) / 1000.0
                ),
            );
            if state.requested_kbps > 0 && state.requested_kbps != state.applied_kbps {
                quality.append(
                    DISABLED,
                    0,
                    &format!(
                        "{} ({:.1} Mbps)",
                        local("Awaiting host confirmation", "等待主机确认"),
                        f64::from(state.requested_kbps) / 1000.0
                    ),
                );
            }
            if state.requested_kbps < 0 {
                quality.append(
                    DISABLED,
                    0,
                    local("Host could not confirm the bitrate", "主机未确认码率变更"),
                );
            }
            menu.submenu(quality, local("Video bitrate", "视频码率"));
        }
    }
    menu.append(SEPARATOR, 0, "");
    menu.append(
        0,
        TOGGLE_FULLSCREEN as usize,
        if state.fullscreen {
            local("Exit full screen", "退出全屏")
        } else {
            local("Full screen", "进入全屏")
        },
    );
    menu.append(
        0,
        MINIMIZE as usize,
        local("Minimize stream window", "最小化串流窗口"),
    );
    if let Some(compact) = compact {
        menu.append(
            checked(compact),
            COMPACT_MENU_ITEM,
            if compact {
                local(
                    "Exit picture-in-picture\tCtrl+Alt+Shift+P",
                    "退出小窗\tCtrl+Alt+Shift+P",
                )
            } else {
                local(
                    "Enter picture-in-picture\tCtrl+Alt+Shift+P",
                    "进入小窗\tCtrl+Alt+Shift+P",
                )
            },
        );
    }
    menu.append(
        checked(state.muted),
        TOGGLE_MUTE as usize,
        local("Mute stream audio", "静音串流声音"),
    );
    if let Some(microphone) = microphone {
        menu.append(
            checked(microphone.enabled) | if microphone.waiting { DISABLED } else { 0 },
            TOGGLE_MICROPHONE as usize,
            if microphone.enabled {
                local("Stop sharing microphone", "关闭麦克风")
            } else {
                local("Share microphone", "开启麦克风")
            },
        );
        if !microphone.detail.is_empty() {
            menu.append(DISABLED, 0, &microphone.detail.replace('&', "&&"));
        }
    }
    menu.append(
        checked(state.stats),
        TOGGLE_STATS as usize,
        local("Performance statistics", "性能数据"),
    );
    if state.local_cursor_available {
        menu.append(
            0,
            TOGGLE_CURSOR as usize,
            local("Toggle local cursor", "切换本地鼠标指针"),
        );
    }
    menu.append(SEPARATOR, 0, "");
    menu.append(
        0,
        DISCONNECT as usize,
        local("Disconnect stream", "断开串流"),
    );
    let mut rect = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetClientRect(window, &mut rect) == 0 {
        return MenuAction::default();
    }
    let (x, y) = anchor.unwrap_or_else(|| ((rect.right / 2).max(0), HEIGHT));
    let mut point = Point { x, y };
    if ClientToScreen(window, &mut point) == 0 {
        return MenuAction::default();
    }
    // A foreground owner can dismiss the popup with a click outside it.
    SetForegroundWindow(window);
    MENU_TICK.set(tick.map(|callback| (callback, context)));
    // The native menu runs its own message loop. Keep the stream's main-thread
    // renderer active while that loop owns the thread.
    let timer = if tick.is_some() {
        SetTimer(null_mut(), 0, 10, Some(menu_timer_tick))
    } else {
        0
    };
    let selected = TrackPopupMenuEx(menu.0, 0x180 | 0x04, point.x, point.y, window, null_mut());
    if timer != 0 {
        KillTimer(null_mut(), timer);
    }
    MENU_TICK.set(None);
    PostMessageW(window, 0, 0, 0); // WM_NULL lets the owner process the end of the menu loop.
    menu_action(selected as usize)
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bar_width() -> i32 {
    WIDTH
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bar_height() -> i32 {
    HEIGHT
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bar_hit(window_width: i32, x: i32, y: i32) -> i32 {
    if window_width < WIDTH || !(5..HEIGHT - 5).contains(&y) {
        return 0;
    }
    let Some(x) = x.checked_sub((window_width - WIDTH) / 2) else {
        return 0;
    };
    BUTTONS
        .iter()
        .position(|&(left, right, _, _)| (left..right).contains(&x))
        .map_or(0, |index| index as i32 + 1)
}

unsafe fn label(dc: Handle, text: &str, left: i32, right: i32) {
    const DT_CENTER_VCENTER_SINGLELINE_NOPREFIX: u32 = 0x825;
    let mut rect = Rect {
        left,
        top: 0,
        right,
        bottom: HEIGHT,
    };
    let text: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(
        dc,
        text.as_ptr(),
        text.len() as i32,
        &mut rect,
        DT_CENTER_VCENTER_SINGLELINE_NOPREFIX,
    );
}

/// Paints a top-down ARGB8888 surface for the active stream renderer.
///
/// # Safety
/// The caller must provide a writable, aligned buffer of at least WIDTH * HEIGHT u32 pixels.
#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_bar_draw(
    pixels: *mut u32,
    pixel_count: usize,
    chinese: bool,
) -> bool {
    let required = (WIDTH * HEIGHT) as usize;
    if pixels.is_null() || !pixels.is_aligned() || pixel_count < required {
        return false;
    }
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        return false;
    }
    let mut bitmap_pixels: *mut c_void = null_mut();
    let info = BitmapInfo {
        size: 40,
        width: WIDTH,
        height: -HEIGHT,
        planes: 1,
        bits_per_pixel: 32,
        compression: 0,
        image_size: 0,
        horizontal_resolution: 0,
        vertical_resolution: 0,
        colors_used: 0,
        important_colors: 0,
        first_color: 0,
    };
    let bitmap = CreateDIBSection(dc, &info, 0, &mut bitmap_pixels, null_mut(), 0);
    if bitmap.is_null() {
        DeleteDC(dc);
        return false;
    }
    let previous_bitmap = SelectObject(dc, bitmap);
    let previous_font = SelectObject(dc, GetStockObject(17)); // DEFAULT_GUI_FONT
    let bitmap_data = bitmap_pixels.cast::<u32>();
    {
        let surface = slice::from_raw_parts_mut(bitmap_data, required);
        surface.fill(0xff141d1c);
        for (index, &(left, right, _, _)) in BUTTONS.iter().enumerate() {
            let color = if index == 1 { 0xff623635 } else { 0xff2a453f };
            for row in surface
                .chunks_exact_mut(WIDTH as usize)
                .skip(5)
                .take((HEIGHT - 10) as usize)
            {
                row[left as usize..right as usize].fill(color);
            }
        }
    }

    SetBkMode(dc, 1); // TRANSPARENT
    SetTextColor(dc, 0x00f8fbf3); // GDI COLORREF stores RGB in low-to-high byte order.
    label(dc, "PiuLink", 0, BUTTONS[0].0);
    for &(left, right, english, chinese_label) in &BUTTONS {
        label(
            dc,
            if chinese { chinese_label } else { english },
            left,
            right,
        );
    }
    GdiFlush();

    let output = slice::from_raw_parts_mut(pixels, required);
    let rendered = slice::from_raw_parts(bitmap_data, required);
    for (pixel, &painted) in output.iter_mut().zip(rendered) {
        *pixel = painted | 0xff000000;
    }
    SelectObject(dc, previous_font);
    SelectObject(dc, previous_bitmap);
    DeleteObject(bitmap);
    DeleteDC(dc);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_only_visible_button_rectangles() {
        let left = (1280 - WIDTH) / 2;
        assert_eq!(pl_client_stream_bar_hit(1280, left + 85, 5), 1);
        assert_eq!(pl_client_stream_bar_hit(1280, left + 207, 5), 0);
        assert_eq!(pl_client_stream_bar_hit(1280, left + 212, 36), 2);
        assert_eq!(pl_client_stream_bar_hit(1280, left + 212, 37), 0);
        assert_eq!(pl_client_stream_bar_hit(200, 100, 5), 0);
        assert_eq!(pl_client_stream_bar_hit(1280, i32::MIN, 5), 0);
    }

    #[test]
    fn draws_both_locales_and_leaves_short_buffers_untouched() {
        let len = (WIDTH * HEIGHT) as usize;
        let mut english = vec![0; len];
        let mut chinese = vec![0; len];
        unsafe {
            assert!(!pl_client_stream_bar_draw(
                english.as_mut_ptr(),
                len - 1,
                false
            ));
            assert!(english.iter().all(|&pixel| pixel == 0));
            assert!(pl_client_stream_bar_draw(english.as_mut_ptr(), len, false));
            assert!(pl_client_stream_bar_draw(chinese.as_mut_ptr(), len, true));
        }
        assert_ne!(english, chinese);
        for pixels in [english, chinese] {
            assert!(pixels.iter().all(|pixel| pixel >> 24 == 0xff));
            assert_eq!(pixels[(5 * WIDTH + BUTTONS[0].0) as usize], 0xff2a453f);
            assert_eq!(pixels[(5 * WIDTH + BUTTONS[1].0) as usize], 0xff623635);
            assert!(pixels.contains(&0xfff3fbf8));
        }
    }

    #[test]
    fn maps_display_and_quality_commands_without_aliasing() {
        assert_eq!(
            menu_action(11),
            MenuAction {
                kind: DISPLAY_MODE,
                value: -1920
            }
        );
        assert_eq!(
            menu_action(25),
            MenuAction {
                kind: DISPLAY_MODE,
                value: 120
            }
        );
        assert_eq!(
            menu_action(30),
            MenuAction {
                kind: BITRATE,
                value: 0
            }
        );
        assert_eq!(
            menu_action(41),
            MenuAction {
                kind: BITRATE,
                value: -1
            }
        );
        assert_eq!(menu_action(99), MenuAction::default());
        assert_eq!(
            menu_action(COMPACT_MENU_ITEM),
            MenuAction {
                kind: TOGGLE_COMPACT,
                value: 0
            }
        );
        assert_eq!(
            menu_action(42),
            MenuAction {
                kind: DISPLAY_MODE,
                value: REFRESH_DISPLAY_MENU
            }
        );
        assert_eq!(
            menu_action(1024),
            MenuAction {
                kind: DISPLAY_MODE,
                value: 1024
            }
        );
    }

    #[test]
    fn validates_complete_monitor_snapshots_before_replacing_them() {
        let line = br#"{"command":"displayMenuSnapshot","data":"1000,1,1,E698BEE7A4BAE599A82631;1001,2,0,313932307831303830","protocolVersion":1}"#;
        let items = parse_display_items(display_menu_payload(line).unwrap()).unwrap();
        assert_eq!(
            items[0],
            DisplayItem {
                token: 1000,
                desktop: false,
                current: true,
                title: "显示器&1".to_owned()
            }
        );
        assert_eq!(
            items[1],
            DisplayItem {
                token: 1001,
                desktop: true,
                current: false,
                title: "1920x1080".to_owned()
            }
        );
        assert_eq!(parse_display_items(b""), Some(Vec::new()));
        for malformed in [
            &b"999,1,1,41"[..],
            b"1000,1,2,41",
            b"1000,1,1,4",
            b"1000,1,1,00",
            b"1000,2,0,ff",
            b"1000,1,1,41;1000,2,1,42",
        ] {
            assert_eq!(parse_display_items(malformed), None);
        }
        assert!(display_menu_payload(
            br#"{"command":"displayMenuSnapshot","data":"","protocolVersion":2}"#
        )
        .is_none());
    }

    #[test]
    fn waits_for_host_before_accepting_another_display_request() {
        pl_client_stream_display_reset();
        pl_client_stream_display_queue(-999);
        assert_eq!(pl_client_stream_display_take(), 0);
        pl_client_stream_display_queue(-1920);
        pl_client_stream_display_queue(30);
        assert_eq!(pl_client_stream_display_take(), -1920);
        assert_eq!(pl_client_stream_display_take(), 0);
        pl_client_stream_display_finish(true);
        assert_eq!(DISPLAY_STATUS.load(Relaxed), DISPLAY_APPLIED);
        pl_client_stream_display_queue(60);
        assert_eq!(pl_client_stream_display_take(), 60);
        pl_client_stream_display_finish(false);
        assert_eq!(DISPLAY_STATUS.load(Relaxed), DISPLAY_FAILED);
    }
}
