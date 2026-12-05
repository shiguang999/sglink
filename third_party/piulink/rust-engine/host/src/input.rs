use crate::{input_batch, keyboard, media_crypto, native_pointer, pointer_geometry::Viewport, pointer_packet};
use anyhow::Result;
use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[path = "key_state.rs"]
mod key_state;
#[path = "key_scan.rs"]
mod key_scan;
#[path = "input_policy.rs"]
mod policy;
#[path = "input_mouse_buttons.rs"]
mod mouse_buttons;
#[path = "dxgi_sdr/thread_desktop.rs"]
mod thread_desktop;
use policy::{HORIZONTAL_WHEEL, VERTICAL_WHEEL};

struct InputDesktop(thread_desktop::Binding);

impl Default for InputDesktop {
    fn default() -> Self {
        Self(thread_desktop::Binding::new())
    }
}

impl InputDesktop {
    fn follow_input(&mut self) -> bool {
        self.0
            .follow_input_with_access(thread_desktop::INPUT_DESKTOP_ACCESS)
    }
}

#[derive(Default)]
struct Sequences {
    newest: u32,
    seen: BTreeSet<u32>,
}
impl Sequences {
    fn accept(&mut self, seq: u32) -> bool {
        // ENet orders individual channels; mouse and keyboard can overtake one another.
        const WINDOW: u32 = 1024;
        if self.newest.saturating_sub(seq) >= WINDOW {
            return false;
        }
        if seq > self.newest {
            self.newest = seq;
            let cutoff = seq.saturating_sub(WINDOW - 1);
            while self.seen.first().is_some_and(|n| *n < cutoff) {
                self.seen.pop_first();
            }
        }
        self.seen.insert(seq)
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingInput {
    bytes: [u8; 36],
    len: u8,
}

impl PendingInput {
    fn from_slice(src: &[u8]) -> Self {
        let mut bytes = [0u8; 36];
        bytes[..src.len()].copy_from_slice(src);
        Self {
            bytes,
            len: src.len() as u8,
        }
    }
    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
    fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.bytes[..self.len as usize]
    }
}

impl PartialEq<[u8]> for PendingInput {
    fn eq(&self, other: &[u8]) -> bool {
        self.as_slice() == other
    }
}

impl PartialEq for PendingInput {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for PendingInput {}

#[derive(Default)]
pub struct SessionInput {
    replay: Sequences,
    pending: VecDeque<PendingInput>,
    policy: policy::Policy,
    keys: key_state::Keyboard,
    display_shortcut: Option<usize>,
    cursor_toggled: bool,
    buttons: mouse_buttons::MouseButtons,
    target: Option<PointerTarget>,
    absolute: Option<([i32; 2], [i32; 2])>,
    relative_pointer: bool,
    pointers: Option<native_pointer::Pointers>,
    needs_recovery: bool,
    last_rejection: Option<Instant>,
    desktop: InputDesktop,
    pub gamepads: crate::gamepad::Gamepads,
}

#[derive(Clone, Copy)]
pub struct Settings {
    gamepads: crate::gamepad::Settings,
    native_pointer: bool,
    controls: policy::Settings,
    keyboard: key_state::Settings,
}

impl Settings {
    pub fn read(config: &str) -> Self {
        use crate::engine_config::enabled;
        let mouse = enabled(config, "mouse");
        Self {
            gamepads: crate::gamepad::Settings::read(config),
            native_pointer: enabled(config, "native_pen_touch")
                && mouse
                && native_pointer::available(),
            controls: policy::Settings {
                keyboard: enabled(config, "keyboard"),
                mouse,
                high_resolution_scrolling: enabled(config, "high_resolution_scrolling"),
            },
            keyboard: key_state::Settings::read(config),
        }
    }

    pub fn feature_flags(self) -> u8 {
        self.gamepads.feature_flags() | u8::from(self.native_pointer)
    }
}

#[derive(PartialEq, Eq)]
pub struct PointerTarget {
    pub monitor: usize,
    pub video: [u32; 2],
}

impl PointerTarget {
    fn with_viewport<T>(&self, f: impl FnOnce(Option<Viewport>) -> T) -> T {
        self.with_screen_viewport(|v| f(v.map(|(viewport, _)| viewport)))
    }

    fn with_screen_viewport<T>(&self, f: impl FnOnce(Option<(Viewport, [i32; 2])>) -> T) -> T {
        use windows_sys::Win32::{
            Graphics::Gdi::{GetMonitorInfoW, MONITORINFO},
            UI::{
                HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
                WindowsAndMessaging::{
                    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                    SM_YVIRTUALSCREEN,
                },
            },
        };
        // SendInput also interprets VIRTUALDESK coordinates using the caller's
        // DPI context. Keep the physical geometry and delivery in the same scope.
        unsafe {
            let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if previous.is_null() {
                return f(None);
            }
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let found = GetMonitorInfoW(self.monitor as _, &mut info);
            let r = info.rcMonitor;
            let virtual_origin = [
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
            ];
            let viewport = Viewport {
                origin: [r.left - virtual_origin[0], r.top - virtual_origin[1]],
                display: [r.right - r.left, r.bottom - r.top],
                desktop: [
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                ],
                video: self.video,
            };
            let result = f((found != 0).then_some((viewport, virtual_origin)));
            SetThreadDpiAwarenessContext(previous);
            result
        }
    }

    fn send_absolute(&self, point: [i32; 2], extent: [i32; 2]) -> Result<()> {
        self.with_viewport(|viewport| match viewport.and_then(|v| v.absolute(point, extent)) {
            Some([x, y]) => send(mouse(
                MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE | MOUSEEVENTF_VIRTUALDESK,
                x,
                y,
                0,
            )),
            None => Ok(()),
        })
    }
}
fn keyboard_input(code: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(code),
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
fn key(code: u8, up: bool, stroke: key_state::Stroke) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if key_scan::extended(code) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let scan = key_scan::scan_code(
        code,
        stroke.packet_flags,
        stroke.always_send_scancodes,
        |code| unsafe { MapVirtualKeyW(u32::from(code), MAPVK_VK_TO_VSC) as u16 },
    );
    if scan != 0 {
        keyboard_input(0, scan, flags | KEYEVENTF_SCANCODE)
    } else {
        keyboard_input(u16::from(code), 0, flags)
    }
}
fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
fn button(code: u8, up: bool) -> Option<INPUT> {
    let (down, release, data) = match code {
        1 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        2 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        3 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        4 | 5 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, u32::from(code) - 3),
        _ => return None,
    };
    Some(mouse(if up { release } else { down }, 0, 0, data))
}
fn send_button(code: u8, released: bool) -> Result<()> {
    button(code, released).map_or(Ok(()), send)
}
#[derive(Debug)]
struct InputRejected;

impl std::fmt::Display for InputRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Windows rejected remote keyboard or mouse input")
    }
}

impl std::error::Error for InputRejected {}

#[cfg(test)]
thread_local! {
    static REJECT_INPUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn inject(events: &[INPUT]) -> usize {
    #[cfg(test)]
    if REJECT_INPUT.get() {
        return 0;
    }
    unsafe { SendInput(events, size_of::<INPUT>() as i32) as usize }
}

fn send(event: INPUT) -> Result<()> {
    if inject(&[event]) == 1 {
        Ok(())
    } else {
        Err(InputRejected.into())
    }
}

fn send_keyboard(stroke: key_state::Stroke) -> Result<()> {
    let main = key(stroke.code, stroke.release, stroke);
    if stroke.synthetic == 0 {
        return send(main);
    }
    // Submit one group so another input source cannot interleave modifier changes.
    let mut events = [INPUT::default(); 7];
    let count = stroke.synthetic.count_ones() as usize;
    events[count] = main;
    for (i, (_, code)) in key_state::MODIFIERS
        .into_iter()
        .filter(|(bit, _)| stroke.synthetic & bit != 0)
        .enumerate()
    {
        events[i] = key(code, false, stroke);
        events[count + 1 + i] = key(code, true, stroke);
    }
    let batch = &events[..count * 2 + 1];
    let delivered = inject(batch);
    if delivered != batch.len() {
        for i in 0..count.min(delivered) {
            let release = count + 1 + i;
            if release >= delivered {
                let _ = send(events[release]);
            }
        }
        if delivered > count {
            let _ = send(key(stroke.code, true, stroke));
        }
        return Err(InputRejected.into());
    }
    Ok(())
}

fn send_unicode(bytes: &[u8]) -> Result<()> {
    let events: Vec<_> = crate::unicode_input::events(bytes)
        .map(|(unit, up)| {
            let flags = if up {
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            } else {
                KEYEVENTF_UNICODE
            };
            keyboard_input(0, unit, flags)
        })
        .collect();
    submit_unicode(&events, inject)
}

fn submit_unicode(events: &[INPUT], mut submit: impl FnMut(&[INPUT]) -> usize) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let delivered = submit(events);
    if delivered == events.len() {
        return Ok(());
    }

    let units = events.len() / 2;
    let first_pending_release = units.max(delivered);
    let last_pressed_release = units + units.min(delivered);
    if first_pending_release < last_pressed_release {
        let _ = submit(&events[first_pending_release..last_pressed_release]);
    }
    Err(InputRejected.into())
}

fn next_input(queue: &mut VecDeque<PendingInput>) -> Option<PendingInput> {
    let mut first = queue.pop_front()?;
    let mut index = 0;
    while let Some(next) = queue.get(index) {
        match input_batch::batch(first.as_mut_slice(), next.as_slice()) {
            input_batch::Batch::Merged => {
                queue.remove(index);
            }
            input_batch::Batch::Skip => index += 1,
            input_batch::Batch::Stop => break,
        }
    }
    Some(first)
}

impl SessionInput {
    pub fn take_display_shortcut(&mut self) -> Option<usize> {
        self.display_shortcut.take()
    }

    pub fn take_cursor_toggle(&mut self) -> bool {
        std::mem::take(&mut self.cursor_toggled)
    }

    pub fn new(settings: Settings) -> Self {
        let mut input = Self::default();
        input.policy = policy::Policy::new(settings.controls);
        input.keys = key_state::Keyboard::new(settings.keyboard);
        input.gamepads = crate::gamepad::Gamepads::new(settings.gamepads);
        input.pointers = settings.native_pointer.then(native_pointer::Pointers::default);
        input.desktop.follow_input();
        input
    }
    pub fn poll_pointers(&mut self) {
        if let Some(pointers) = &mut self.pointers {
            pointers.poll(|| self.target.as_ref().is_some_and(|target| {
                target.with_viewport(|viewport| viewport.is_some())
            }));
        }
    }
    pub fn poll_keyboard(&mut self) -> Result<()> {
        let result = self.keys.poll(Instant::now(), send_keyboard);
        self.input_result(result).map(|_| ())
    }
    pub fn poll_mouse(&mut self) -> Result<bool> {
        let result = self.buttons.poll(Instant::now(), send_button);
        self.input_result(result)
    }
    pub fn select_target(&mut self, target: PointerTarget) -> Result<()> {
        if self.target.as_ref() != Some(&target) {
            if let Some(pointers) = &mut self.pointers {
                pointers.cancel();
            }
        }
        // Some receivers suppress repeated absolute coordinates. Preserve the
        // remote pointer location on a new output even when the next event is only a click.
        if let Some((point, extent)) = self.absolute {
            self.input_result(target.send_absolute(point, extent))?;
        }
        self.target = Some(target);
        Ok(())
    }
    pub fn receive(
        &mut self,
        key_bytes: &[u8; 16],
        wire: &[u8],
    ) -> Result<Option<crate::video_control::VideoRequest>> {
        if !(28..=65539).contains(&wire.len()) {
            return Ok(None);
        }
        if wire.len() <= 128 {
            let mut stack = [0u8; 128];
            stack[..wire.len()].copy_from_slice(wire);
            self.receive_in_place(key_bytes, &mut stack[..wire.len()])
        } else {
            let mut record = wire.to_vec();
            self.receive_in_place(key_bytes, &mut record)
        }
    }

    pub fn receive_in_place(
        &mut self,
        key_bytes: &[u8; 16],
        record: &mut [u8],
    ) -> Result<Option<crate::video_control::VideoRequest>> {
        if !(28..=65539).contains(&record.len()) {
            return Ok(None);
        }
        if !media_crypto::control(key_bytes, false, false, 0, record) {
            return Ok(None);
        }
        let seq = u32::from_le_bytes(record[4..8].try_into()?);
        if !self.replay.accept(seq) {
            return Ok(None);
        }
        let kind = u16::from_le_bytes(record[24..26].try_into()?);
        let body = &record[28..];
        if kind != 0x0206 {
            let request = crate::video_control::VideoRequest::decode(kind, body);
            if request.is_some() {
                self.flush_input()?;
            }
            return Ok(request);
        }
        if !unsafe { input_batch::pl_valid_input(body.as_ptr(), body.len()) } {
            return Ok(None);
        }
        // Larger input messages are text and cannot be batched. Bound queued
        // work even if ENet keeps returning records without yielding.
        if body.len() > 36 {
            self.flush_input()?;
            self.deliver_input(body)?;
        } else {
            self.pending.push_back(PendingInput::from_slice(body));
            if self.pending.len() == 32 {
                self.flush_input()?;
            }
        }
        Ok(None)
    }

    pub fn flush_input(&mut self) -> Result<()> {
        while let Some(packet) = next_input(&mut self.pending) {
            if !self.deliver_input(packet.as_slice())? {
                // For example, a rejected pointer move and the clicks that
                // follow it cannot safely be delivered at the old position.
                self.pending.clear();
                break;
            }
        }
        Ok(())
    }

    fn deliver_input(&mut self, body: &[u8]) -> Result<bool> {
        if self.needs_recovery {
            self.desktop.follow_input();
            let releases = self.release_held_input();
            if !self.input_result(releases)? {
                return Ok(false);
            }
            self.needs_recovery = false;
        }
        if !self.poll_mouse()? {
            return Ok(false);
        }
        let mut result = self.input(body);
        if matches!(&result, Err(error) if error.is::<InputRejected>())
            && self.desktop.follow_input()
        {
            result = self.input(body);
        }
        self.input_result(result)
    }

    fn release_held_input(&mut self) -> Result<()> {
        self.keys.release_held(send_keyboard)?;
        self.buttons.release_all(send_button)
    }

    fn input_result(&mut self, result: Result<()>) -> Result<bool> {
        match result {
            Ok(()) => Ok(true),
            Err(error) if error.is::<InputRejected>() => {
                if !self.needs_recovery {
                    self.keys.cancel_repeat();
                    self.buttons.cancel_pending();
                    self.absolute = None;
                    self.policy.clear_wheel_remainders();
                    if let Some(pointers) = &mut self.pointers {
                        pointers.cancel();
                    }
                    self.needs_recovery = true;
                }
                let now = Instant::now();
                if self.last_rejection.is_none_or(|previous| now - previous >= Duration::from_secs(5)) {
                    eprintln!("Input: {error}; releases will be retried on the next input");
                    self.last_rejection = Some(now);
                }
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn input(&mut self, body: &[u8]) -> Result<()> {
        if !unsafe { input_batch::pl_valid_input(body.as_ptr(), body.len()) } {
            return Ok(());
        }
        let magic = u32::from_le_bytes(body[4..8].try_into()?);
        if !self.policy.allows(magic) {
            return Ok(());
        }
        let short = |i| i32::from(i16::from_be_bytes([body[i], body[i + 1]]));
        match magic {
            3 | 4 => {
                let mut k = keyboard::Key {
                    code: 0,
                    flags: 0,
                    modifiers: 0,
                    release: false,
                };
                if !keyboard::pl_read_key(body.try_into()?, &mut k) {
                    return Ok(());
                }
                match self.keys.update(k, Instant::now(), send_keyboard)? {
                    Some(key_state::Shortcut::Display(index)) => self.display_shortcut = Some(index),
                    Some(key_state::Shortcut::ToggleCursor) => self.cursor_toggled = !self.cursor_toggled,
                    None => {}
                }
            }
            7 => {
                self.absolute = None;
                self.relative_pointer = true;
                self.buttons.relative_motion();
                send(mouse(MOUSEEVENTF_MOVE, short(8), short(10), 0))?;
            }
            5 => {
                if let Some(target) = &self.target {
                    let point = [short(8), short(10)];
                    let extent = [short(14), short(16)];
                    if extent.iter().all(|&v| v > 0) {
                        target.send_absolute(point, extent)?;
                        self.absolute = Some((point, extent));
                        self.relative_pointer = false;
                    }
                }
            }
            8 | 9 => {
                let code = body[8];
                if (1..=5).contains(&code) {
                    self.buttons.update(code, magic == 9, !self.relative_pointer, Instant::now(), send_button)?;
                }
            }
            VERTICAL_WHEEL | HORIZONTAL_WHEEL => {
                let horizontal = magic == HORIZONTAL_WHEEL;
                let delta = i16::from_be_bytes([body[8], body[9]]);
                if let Some(delta) = self.policy.wheel_distance(horizontal, delta) {
                    let flags = if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL };
                    send(mouse(flags, 0, 0, delta as u32))?;
                }
            }
            0x17 => send_unicode(&body[8..])?,
            pointer_packet::TOUCH | pointer_packet::PEN => {
                if let (Some(pointers), Some(packet)) = (&mut self.pointers, pointer_packet::Packet::decode(body)) {
                    if let Some(target) = &self.target {
                        target.with_screen_viewport(|viewport| pointers.update_screen(packet, viewport));
                    }
                }
            }
            _ => {
                if let Some((index, event)) = crate::gamepad_report::Event::decode(magic, body) {
                    self.gamepads.dispatch(index, event);
                }
            }
        }
        Ok(())
    }
}
impl Drop for SessionInput {
    fn drop(&mut self) {
        for stroke in self.keys.releases() {
            let _ = send_keyboard(stroke);
        }
        for b in self.buttons.held() {
            let _ = send_button(b, true);
        }
    }
}
#[cfg(test)]
#[path = "tests/pen_touch_desktop.rs"]
mod pointer_desktop;

#[cfg(test)]
#[path = "tests/input_policy_desktop.rs"]
mod policy_desktop;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_unicode_submission_releases_only_delivered_key_downs() {
        let text = "A🚀";
        let events: Vec<_> = crate::unicode_input::events(text.as_bytes())
            .map(|(unit, up)| {
                let flags = if up {
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_UNICODE
                };
                keyboard_input(0, unit, flags)
            })
            .collect();
        let units: Vec<_> = text.encode_utf16().collect();
        let released = |events: &[INPUT]| -> Vec<u16> {
            events
                .iter()
                .map(|event| {
                    let keyboard = unsafe { event.Anonymous.ki };
                    assert_eq!(keyboard.dwFlags, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
                    keyboard.wScan
                })
                .collect()
        };
        for delivered in 0..=events.len() {
            let mut attempt = 0;
            let mut recovery = Vec::new();
            let result = submit_unicode(&events, |batch| {
                attempt += 1;
                if attempt == 1 {
                    assert_eq!(batch.len(), events.len());
                    delivered
                } else {
                    recovery = released(batch);
                    batch.len()
                }
            });
            assert_eq!(result.is_ok(), delivered == events.len());
            assert_eq!(
                recovery,
                units[delivered.saturating_sub(units.len())..delivered.min(units.len())]
            );
        }
    }

    #[test]
    fn coalescing_preserves_other_touch_contacts_and_state_edges() {
        let report = |id: u32, event, position| {
            let mut data = [0u8; 36];
            data[..4].copy_from_slice(&32u32.to_be_bytes());
            data[4..8].copy_from_slice(&0x55000002u32.to_le_bytes());
            data[8] = event;
            data[12..16].copy_from_slice(&id.to_le_bytes());
            data[16] = position;
            PendingInput::from_slice(&data)
        };
        let mut pending = [
            report(1, 3, 10),
            report(2, 3, 20),
            report(1, 3, 30),
            report(1, 4, 40),
            report(1, 3, 50),
        ]
        .into();
        assert_eq!(next_input(&mut pending), Some(report(1, 3, 30)));
        assert_eq!(next_input(&mut pending), Some(report(2, 3, 20)));
        assert_eq!(next_input(&mut pending), Some(report(1, 4, 40)));
        assert_eq!(next_input(&mut pending), Some(report(1, 3, 50)));
        assert_eq!(next_input(&mut pending), None);
    }

    #[test]
    fn key_delivery_prefers_scan_codes_and_keeps_virtual_key_fallback() {
        let stroke = key_state::Stroke {
            code: 0xa3,
            release: true,
            synthetic: 0,
            packet_flags: 0,
            always_send_scancodes: false,
        };
        let normalized = unsafe { key(stroke.code, true, stroke).Anonymous.ki };
        assert_eq!((normalized.wVk.0, normalized.wScan), (0, 29));
        assert_eq!(
            normalized.dwFlags,
            KEYEVENTF_EXTENDEDKEY | KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP
        );
        let local = key_state::Stroke { packet_flags: 1, ..stroke };
        let fallback = unsafe { key(stroke.code, true, local).Anonymous.ki };
        assert_eq!((fallback.wVk.0, fallback.wScan), (0xa3, 0));
        assert_eq!(fallback.dwFlags, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);

        let forced = key_state::Stroke { always_send_scancodes: true, ..local };
        let excluded = unsafe { key(0x13, false, forced).Anonymous.ki };
        assert_eq!((excluded.wVk.0, excluded.wScan), (0x13, 0));
        let excluded = unsafe { key(0x5b, false, forced).Anonymous.ki };
        assert_eq!((excluded.wVk.0, excluded.wScan), (0x5b, 0));
        assert_eq!(excluded.dwFlags, KEYEVENTF_EXTENDEDKEY);
    }

    #[test]
    #[ignore = "moves the physical cursor; requires an interactive secondary monitor"]
    fn absolute_input_stays_on_the_selected_monitor_including_letterbox_edges() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        use windows_sys::Win32::{
            Foundation::POINT,
            UI::WindowsAndMessaging::{GetPhysicalCursorPos, SetPhysicalCursorPos},
        };
        let position = || {
            let mut p = POINT::default();
            assert_ne!(unsafe { GetPhysicalCursorPos(&mut p) }, 0);
            [p.x, p.y]
        };
        struct Restore([i32; 2]);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    SetPhysicalCursorPos(self.0[0], self.0[1]);
                }
            }
        }
        let saved = Restore(position());
        let display = crate::display::active_displays()
            .into_iter()
            .find(|row| row["info"]["primary"] == false)
            .expect("requires a secondary monitor");
        let index = crate::display::output_index(display["device_id"].as_str().unwrap()).unwrap();
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        let desc = unsafe {
            factory
                .EnumAdapters1(0)
                .unwrap()
                .EnumOutputs(index)
                .unwrap()
                .GetDesc()
        }
        .unwrap();
        let mode = crate::display::current_mode(&desc.DeviceName).unwrap();
        let origin = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
        let (w, h) = (mode.dmPelsWidth as i32, mode.dmPelsHeight as i32);
        let mut input = SessionInput::default();
        let packet = |x: i16, y: i16| {
            let mut p = [0; 18];
            p[..4].copy_from_slice(&14u32.to_be_bytes());
            p[4..8].copy_from_slice(&5u32.to_le_bytes());
            p[8..10].copy_from_slice(&x.to_be_bytes());
            p[10..12].copy_from_slice(&y.to_be_bytes());
            p[14..16].copy_from_slice(&1000i16.to_be_bytes());
            p[16..18].copy_from_slice(&1000i16.to_be_bytes());
            p
        };
        input.input(&packet(0, 0)).unwrap();
        assert_eq!(position(), saved.0, "input before capture must be ignored");
        input.target = Some(PointerTarget {
            monitor: desc.Monitor.0 as usize,
            video: [w as u32, 2 * h as u32],
        });
        // The encoded video has black bars covering its top and bottom quarters.
        for (x, y, px, py) in [
            (0, 0, 0, 0),
            (1000, 1000, w - 1, h - 1),
            (500, 500, w / 2, h / 2),
            (250, 125, w / 4, 0),
            (750, 875, 3 * w / 4, h - 1),
        ] {
            input.input(&packet(x, y)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
            let [a, b] = position();
            assert!((origin.x..origin.x + w).contains(&a) && (origin.y..origin.y + h).contains(&b));
            assert!(
                (a - origin.x - px).abs() <= 1 && (b - origin.y - py).abs() <= 1,
                "{x},{y} mapped to {a},{b}"
            );
        }
        let target = |height| PointerTarget {
            monitor: desc.Monitor.0 as usize,
            video: [w as u32, height],
        };
        input.select_target(target(h as u32)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let [x, y] = position();
        assert!((x - origin.x - 3 * w / 4).abs() <= 1 && (y - origin.y - 7 * h / 8).abs() <= 1);
        // Relative motion invalidates the saved absolute position. Selecting
        // another viewport must not pull a mouse back to an old touch location.
        let mut relative = [0; 12];
        relative[..4].copy_from_slice(&8u32.to_be_bytes());
        relative[4..8].copy_from_slice(&7u32.to_le_bytes());
        relative[8..10].copy_from_slice(&4i16.to_be_bytes());
        input.input(&relative).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let before = position();
        input.select_target(target(2 * h as u32)).unwrap();
        assert_eq!(position(), before);
    }
    #[test]
    fn only_authenticated_fresh_recovery_requests_reach_the_encoder() {
        use crate::video_control::VideoRequest;
        let key = [9; 16];
        let packet = |kind: u16, seq, payload: &[u8]| {
            let mut bytes = vec![0; 28 + payload.len()];
            bytes[24..26].copy_from_slice(&kind.to_le_bytes());
            bytes[26..28].copy_from_slice(&(payload.len() as u16).to_le_bytes());
            bytes[28..].copy_from_slice(payload);
            assert!(media_crypto::control(&key, false, true, seq, &mut bytes));
            bytes
        };
        let mut input = SessionInput::default();
        let idr = packet(0x0302, 5, &[0, 0]);
        let mut damaged = idr.clone();
        damaged[8] ^= 1;
        assert_eq!(input.receive(&key, &damaged).unwrap(), None);
        assert_eq!(
            input.receive(&key, &idr).unwrap(),
            Some(VideoRequest::Keyframe)
        );
        assert_eq!(input.receive(&key, &idr).unwrap(), None);
        let command = packet(0x55a0, 8, &[1, 0, 0, 0, 0x70, 0x17, 0, 0]);
        let mut damaged = command.clone();
        damaged[35] ^= 1;
        assert_eq!(input.receive(&key, &damaged).unwrap(), None);
        assert_eq!(
            input.receive(&key, &command).unwrap(),
            Some(VideoRequest::Extension { operation: 1, value: 6000 })
        );
        assert_eq!(input.receive(&key, &command).unwrap(), None);
        assert_eq!(
            input.receive(&key, &packet(0x0301, 6, &[0; 15])).unwrap(),
            None
        );
        let range = [(-2i64).to_le_bytes(), 42i64.to_le_bytes()].concat();
        assert_eq!(
            input.receive(&key, &packet(0x0301, 7, &range)).unwrap(),
            Some(VideoRequest::Invalidate {
                first: -2,
                last: 42
            })
        );
    }
    #[test]
    fn accepts_reordered_channels_once() {
        let mut seq = Sequences::default();
        for n in [0, 5, 4, 7, 6] {
            assert!(seq.accept(n));
            assert!(!seq.accept(n));
        }
        assert!(seq.accept(2000));
        assert!(!seq.accept(5));
        assert!(seq.accept(1999));
    }
}
