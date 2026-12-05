//! Read-only companion input hints scoped to the captured display.
use super::{
    Bounds, CFRelease, CGDisplayBounds, CGEventCreate, CGEventGetLocation, Event, Input, Point,
    Size,
};
use std::{
    ffi::{c_char, c_void, CStr},
    mem::MaybeUninit,
    ptr::{null, null_mut, NonNull},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

type CfRef = *const c_void;
const UTF8_STRING: u32 = 0x0800_0100;
const AX_POINT: u32 = 1;
const AX_SIZE: u32 = 2;
const AX_RECT: u32 = 3;
const AX_RANGE: u32 = 4;
const PROBE_BUDGET: Duration = Duration::from_millis(180);
const CALL_BUDGET: Duration = Duration::from_millis(25);
const MAX_HIT_DEPTH: usize = 8;

pub(super) type NormalizedPoint = (f64, f64);
pub(super) type Viewport = (Option<NormalizedPoint>, Option<NormalizedPoint>);

#[repr(C)]
#[derive(Clone, Copy)]
struct Range {
    location: isize,
    length: isize,
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementCreateSystemWide() -> CfRef;
    fn AXUIElementSetMessagingTimeout(element: CfRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: CfRef, name: CfRef, output: *mut CfRef) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: CfRef,
        name: CfRef,
        parameter: CfRef,
        output: *mut CfRef,
    ) -> i32;
    fn AXUIElementCopyElementAtPosition(element: CfRef, x: f32, y: f32, output: *mut CfRef) -> i32;
    fn AXUIElementIsAttributeSettable(element: CfRef, name: CfRef, output: *mut u8) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CfRef, kind: u32, output: *mut c_void) -> u8;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CfRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFEqual(first: CfRef, second: CfRef) -> u8;
    fn CFGetTypeID(object: CfRef) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(object: CfRef) -> u8;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithCString(allocator: CfRef, bytes: *const c_char, encoding: u32) -> CfRef;
    fn CFStringGetCString(object: CfRef, bytes: *mut c_char, size: isize, encoding: u32) -> u8;
}

struct Object(NonNull<c_void>);

impl Object {
    fn owned(raw: CfRef) -> Option<Self> {
        NonNull::new(raw.cast_mut()).map(Self)
    }

    fn as_ref(&self) -> CfRef {
        self.0.as_ptr()
    }

    fn name(value: &CStr) -> Option<Self> {
        Self::owned(unsafe { CFStringCreateWithCString(null(), value.as_ptr(), UTF8_STRING) })
    }

    fn element(self) -> Option<Self> {
        (unsafe { CFGetTypeID(self.as_ref()) == AXUIElementGetTypeID() }).then_some(self)
    }

    fn string(&self) -> Option<String> {
        if unsafe { CFGetTypeID(self.as_ref()) != CFStringGetTypeID() } {
            return None;
        }
        let mut buffer = [0; 64];
        let copied = unsafe {
            CFStringGetCString(
                self.as_ref(),
                buffer.as_mut_ptr(),
                buffer.len() as isize,
                UTF8_STRING,
            )
        };
        if copied == 0 {
            return None;
        }
        unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_str()
            .ok()
            .map(str::to_owned)
    }

    fn boolean(&self) -> Option<bool> {
        unsafe {
            (CFGetTypeID(self.as_ref()) == CFBooleanGetTypeID())
                .then(|| CFBooleanGetValue(self.as_ref()) != 0)
        }
    }

    /// Callers pass the C representation corresponding to the AX value kind.
    unsafe fn value<T>(&self, kind: u32) -> Option<T> {
        if unsafe { CFGetTypeID(self.as_ref()) != AXValueGetTypeID() } {
            return None;
        }
        let mut value = MaybeUninit::<T>::uninit();
        if unsafe { AXValueGetValue(self.as_ref(), kind, value.as_mut_ptr().cast()) } != 0 {
            Some(unsafe { value.assume_init() })
        } else {
            None
        }
    }

    fn equals(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.as_ref(), other.as_ref()) != 0 }
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        unsafe { CFRelease(self.as_ref()) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Field,
    Area,
    ComboBox,
    Document,
    Group,
    StaticText,
    Other,
}

fn role(name: &str) -> Role {
    match name {
        "AXTextField" | "AXSearchField" => Role::Field,
        "AXTextArea" => Role::Area,
        "AXComboBox" => Role::ComboBox,
        "AXDocument" | "AXWebArea" => Role::Document,
        "AXGroup" | "AXLayoutItem" => Role::Group,
        "AXStaticText" => Role::StaticText,
        _ => Role::Other,
    }
}

fn editable(
    role: Role,
    enabled: bool,
    secure: bool,
    writable_value: bool,
    editable_root: bool,
) -> bool {
    enabled
        && match role {
            Role::Field => secure || writable_value || editable_root,
            Role::Area | Role::ComboBox | Role::Document => writable_value || editable_root,
            Role::Group => editable_root,
            Role::StaticText | Role::Other => false,
        }
}

fn allows_hit_parent(role: Role) -> bool {
    matches!(role, Role::Group | Role::StaticText)
}

struct Editor {
    element: Object,
    secure: bool,
}

struct Probe {
    system: Object,
    deadline: Instant,
}

impl Probe {
    fn open() -> Option<Self> {
        if unsafe { AXIsProcessTrusted() } == 0 {
            return None;
        }
        Some(Self {
            system: Object::owned(unsafe { AXUIElementCreateSystemWide() })?,
            deadline: Instant::now() + PROBE_BUDGET,
        })
    }

    fn prepare(&self, element: &Object) -> bool {
        let time = self
            .deadline
            .saturating_duration_since(Instant::now())
            .min(CALL_BUDGET);
        !time.is_zero()
            && unsafe { AXUIElementSetMessagingTimeout(element.as_ref(), time.as_secs_f32()) == 0 }
    }

    fn attribute(&self, element: &Object, name: &CStr) -> Option<Object> {
        let name = Object::name(name)?;
        if !self.prepare(element) {
            return None;
        }
        let mut output = null();
        let status =
            unsafe { AXUIElementCopyAttributeValue(element.as_ref(), name.as_ref(), &mut output) };
        let output = Object::owned(output);
        (status == 0).then_some(output).flatten()
    }

    fn hit(&self, point: Point) -> Option<Object> {
        if !self.prepare(&self.system) {
            return None;
        }
        let mut output = null();
        // The system-wide AX hit test uses WindowServer z-order and Quartz
        // top-left screen coordinates, even when a different app covers the editor.
        let status = unsafe {
            AXUIElementCopyElementAtPosition(
                self.system.as_ref(),
                point.x as f32,
                point.y as f32,
                &mut output,
            )
        };
        let output = Object::owned(output);
        (status == 0).then_some(output).flatten()?.element()
    }

    fn settable(&self, element: &Object, name: &CStr) -> bool {
        let Some(name) = Object::name(name) else {
            return false;
        };
        if !self.prepare(element) {
            return false;
        }
        let mut writable = 0;
        unsafe {
            AXUIElementIsAttributeSettable(element.as_ref(), name.as_ref(), &mut writable) == 0
                && writable != 0
        }
    }

    fn focused(&self) -> Option<Object> {
        self.attribute(&self.system, c"AXFocusedUIElement")?
            .element()
    }

    fn role(&self, element: &Object) -> Option<Role> {
        Some(role(&self.attribute(element, c"AXRole")?.string()?))
    }

    fn editor(&self) -> Option<Editor> {
        let element = self.focused()?;
        let role = self.role(&element)?;
        if matches!(role, Role::Other | Role::StaticText)
            || self.attribute(&element, c"AXEnabled")?.boolean() != Some(true)
        {
            return None;
        }
        let secure = role == Role::Field
            && self
                .attribute(&element, c"AXSubrole")
                .and_then(|value| value.string())
                .as_deref()
                == Some("AXSecureTextField");
        // AXValue is only tested for writability. Its contents (including
        // password values) are never copied or returned by the probe.
        let writable = !secure && role != Role::Group && self.settable(&element, c"AXValue");
        let editable_root = !secure
            && !writable
            && self
                .attribute(&element, c"AXEditableAncestor")
                .and_then(Object::element)
                .is_some_and(|ancestor| ancestor.equals(&element));
        editable(role, true, secure, writable, editable_root).then_some(Editor { element, secure })
    }

    fn bounds(&self, element: &Object) -> Option<Bounds> {
        let position = self.attribute(element, c"AXPosition")?;
        let size = self.attribute(element, c"AXSize")?;
        Some(Bounds {
            origin: unsafe { position.value(AX_POINT)? },
            size: unsafe { size.value(AX_SIZE)? },
        })
    }

    fn text_focus(&self, point: Point) -> Option<bool> {
        let editor = self.editor()?.element;
        let window = self.attribute(&editor, c"AXWindow")?.element()?;
        if normalize(self.bounds(&editor)?, point).is_none()
            || normalize(self.bounds(&window)?, point).is_none()
        {
            return Some(false);
        }
        let mut hit = self.hit(point)?;
        for _ in 0..MAX_HIT_DEPTH {
            if hit.equals(&editor) {
                return Some(self.focused()?.equals(&editor));
            }
            if !allows_hit_parent(self.role(&hit)?) {
                return Some(false);
            }
            hit = self.attribute(&hit, c"AXParent")?.element()?;
        }
        Some(false)
    }

    fn caret(&self) -> Option<Point> {
        let editor = self.editor()?;
        if editor.secure {
            return None;
        }
        let selected = self.attribute(&editor.element, c"AXSelectedTextRange")?;
        let selection: Range = unsafe { selected.value(AX_RANGE)? };
        let range = insertion_range(selection)?;
        let range =
            Object::owned(unsafe { AXValueCreate(AX_RANGE, (&range as *const Range).cast()) })?;
        let name = Object::name(c"AXBoundsForRange")?;
        if !self.prepare(&editor.element) {
            return None;
        }
        let mut output = null();
        let status = unsafe {
            AXUIElementCopyParameterizedAttributeValue(
                editor.element.as_ref(),
                name.as_ref(),
                range.as_ref(),
                &mut output,
            )
        };
        let output = Object::owned(output);
        let output = (status == 0).then_some(output).flatten()?;
        let rectangle: Bounds = unsafe { output.value(AX_RECT)? };
        let position = caret_center(rectangle)?;
        let window = self.attribute(&editor.element, c"AXWindow")?.element()?;
        normalize(self.bounds(&window)?, position)?;
        self.focused()?.equals(&editor.element).then_some(position)
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // A system-wide AX object sets a process-local timeout. Restore it
        // before another caller is allowed to start a probe.
        unsafe { AXUIElementSetMessagingTimeout(self.system.as_ref(), 0.0) };
    }
}

static PROBING: AtomicBool = AtomicBool::new(false);
struct ProbeSlot;

impl Drop for ProbeSlot {
    fn drop(&mut self) {
        PROBING.store(false, Ordering::Release);
    }
}

fn probe<T: Send + 'static>(
    operation: impl FnOnce(&Probe) -> Option<T> + Send + 'static,
) -> Option<T> {
    bounded_probe(move || Probe::open().as_ref().and_then(operation))
}

fn bounded_probe<T: Send + 'static>(
    operation: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    PROBING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
        .ok()?;
    let slot = ProbeSlot;
    let (sender, receiver) = mpsc::sync_channel(1);
    // If a provider stalls despite its native deadline, only this worker is
    // occupied. The companion request and later polls return promptly.
    thread::Builder::new()
        .name("piulink-input-focus".into())
        .spawn(move || {
            let _slot = slot;
            let _ = sender.send(operation());
        })
        .ok()?;
    receiver.recv_timeout(PROBE_BUDGET).ok().flatten()
}

fn insertion_range(selection: Range) -> Option<Range> {
    if selection.location < 0 || selection.length < 0 {
        return None;
    }
    Some(Range {
        location: selection.location.checked_add(selection.length)?,
        length: 0,
    })
}

fn caret_center(rect: Bounds) -> Option<Point> {
    let midline = rect.origin.y + rect.size.height / 2.0;
    (rect.origin.x.is_finite()
        && midline.is_finite()
        && rect.size.width.is_finite()
        && rect.size.width >= 0.0
        && rect.size.height.is_finite()
        && rect.size.height > 0.0)
        .then_some(Point {
            x: rect.origin.x,
            y: midline,
        })
}

fn normalize(bounds: Bounds, point: Point) -> Option<NormalizedPoint> {
    let Size { width, height } = bounds.size;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let x = (point.x - bounds.origin.x) / width;
    let y = (point.y - bounds.origin.y) / height;
    ((0.0..1.0).contains(&x) && (0.0..1.0).contains(&y)).then_some((x, y))
}

fn display_bounds(display: u32) -> Option<Bounds> {
    if !Input::display_active(display) {
        return None;
    }
    let bounds = unsafe { CGDisplayBounds(display) };
    normalize(bounds, bounds.origin)?;
    Some(bounds)
}

fn pointer() -> Option<Point> {
    let event = Event::new(unsafe { CGEventCreate(null_mut()) }).ok()?;
    Some(unsafe { CGEventGetLocation(event.0.as_ptr()) })
}

pub(super) fn viewport(display: u32, include_caret: bool) -> Option<Viewport> {
    let bounds = display_bounds(display)?;
    let position = pointer().and_then(|point| normalize(bounds, point));
    let caret = if include_caret {
        probe(Probe::caret).and_then(|point| normalize(bounds, point))
    } else {
        None
    };
    Some((position, caret))
}

pub(super) fn text_focus_at_pointer(display: u32) -> Option<bool> {
    let bounds = display_bounds(display)?;
    let position = pointer()?;
    if normalize(bounds, position).is_none() {
        return Some(false);
    }
    Some(probe(move |probe| probe.text_focus(position)).unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_enabled_editors_can_trigger_a_keyboard_hint() {
        for (name, enabled, secure, writable, root, expected) in [
            ("AXTextField", true, false, true, false, true),
            ("AXSearchField", true, false, true, false, true),
            ("AXTextField", true, false, false, false, false),
            ("AXTextField", false, false, true, false, false),
            ("AXTextField", true, true, false, false, true),
            ("AXTextField", false, true, false, false, false),
            ("AXTextArea", true, false, true, false, true),
            ("AXTextArea", true, false, false, false, false),
            ("AXComboBox", true, false, false, false, false),
            ("AXComboBox", true, false, true, false, true),
            ("AXWebArea", true, false, false, true, true),
            ("AXDocument", true, false, false, false, false),
            ("AXGroup", true, false, false, true, true),
            ("AXGroup", true, false, true, false, false),
            ("AXStaticText", true, false, false, true, false),
            ("AXButton", true, false, true, true, false),
        ] {
            assert_eq!(
                editable(role(name), enabled, secure, writable, root),
                expected,
                "{name}"
            );
        }
        assert!(allows_hit_parent(role("AXStaticText")));
        assert!(allows_hit_parent(role("AXGroup")));
        for name in ["AXButton", "AXLink", "AXWindow", "AXTextField"] {
            assert!(!allows_hit_parent(role(name)), "{name}");
        }
    }

    #[test]
    fn geometry_and_selected_range_round_trip_through_native_ax_values() {
        let bounds = Bounds {
            origin: Point {
                x: -1080.0,
                y: 120.0,
            },
            size: Size {
                width: 1080.0,
                height: 720.0,
            },
        };
        assert_eq!(
            normalize(
                bounds,
                Point {
                    x: -540.0,
                    y: 480.0
                }
            ),
            Some((0.5, 0.5))
        );
        assert!(normalize(bounds, Point { x: 0.0, y: 480.0 }).is_none());
        assert!(normalize(
            bounds,
            Point {
                x: -540.0,
                y: f64::NAN
            }
        )
        .is_none());
        let caret = Bounds {
            origin: Point {
                x: -540.0,
                y: 471.0,
            },
            size: Size {
                width: 0.0,
                height: 18.0,
            },
        };
        let object =
            Object::owned(unsafe { AXValueCreate(AX_RECT, (&caret as *const Bounds).cast()) })
                .unwrap();
        let decoded: Bounds = unsafe { object.value(AX_RECT) }.unwrap();
        assert_eq!(
            normalize(bounds, caret_center(decoded).unwrap()),
            Some((0.5, 0.5))
        );
        assert!(unsafe { object.value::<Range>(AX_RANGE) }.is_none());

        let selected = Range {
            location: 3,
            length: 5,
        };
        let object =
            Object::owned(unsafe { AXValueCreate(AX_RANGE, (&selected as *const Range).cast()) })
                .unwrap();
        let selected = unsafe { object.value(AX_RANGE) }.unwrap();
        let range = insertion_range(selected).unwrap();
        assert_eq!((range.location, range.length), (8, 0));
        assert!(insertion_range(Range {
            location: isize::MAX,
            length: 1
        })
        .is_none());
        assert!(insertion_range(Range {
            location: -1,
            length: 0
        })
        .is_none());
    }

    #[test]
    fn an_unresponsive_provider_does_not_block_or_spawn_parallel_probes() {
        let (release, wait) = mpsc::sync_channel(1);
        let started = Instant::now();
        assert_eq!(bounded_probe(move || wait.recv().ok()), None);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(bounded_probe(|| Some(())), None);
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while PROBING.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(bounded_probe(|| Some(42)), Some(42));
    }
}
