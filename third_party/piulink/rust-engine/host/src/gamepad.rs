use crate::engine_config::option;
use crate::gamepad_report::{self as report, Ds4Report, Event, State, BACK, GUIDE, MAX_PADS};
use anyhow::Result;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
use vigem_rust::{
    BusError, Client, ClientError, Ds4Notification, DualShock4, NotificationReceiver, Ready,
    TargetHandle, X360Notification, Xbox360,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Model {
    Auto,
    Xbox,
    DualShock,
}

const SUPPORTED_MODELS: [(&str, Model); 3] = [
    ("auto", Model::Auto),
    ("x360", Model::Xbox),
    ("ds4", Model::DualShock),
];

fn configured_model(name: Option<&str>) -> Model {
    SUPPORTED_MODELS.iter()
        .find_map(|&(option, model)| (Some(option) == name).then_some(model))
        .unwrap_or(SUPPORTED_MODELS[0].1)
}

#[derive(Clone, Copy)]
pub struct Settings {
    enabled: bool,
    model: Model,
    motion_as_ds4: bool,
    touch_as_ds4: bool,
    back_as_touch: bool,
    back_timeout: Option<Duration>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::read("")
    }
}
impl Settings {
    pub fn read(config: &str) -> Self {
        let flag = |key| {
            option(config, key).is_none_or(|v| {
                matches!(v.as_str(), "true" | "yes" | "enable" | "enabled" | "on")
                    || v.contains('1')
            })
        };
        Self {
            enabled: flag("controller"),
            model: configured_model(option(config, "gamepad").as_deref()),
            motion_as_ds4: flag("motion_as_ds4"),
            touch_as_ds4: flag("touchpad_as_ds4"),
            back_as_touch: flag("ds4_back_as_touchpad_click"),
            back_timeout: option(config, "back_button_timeout")
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_millis),
        }
    }
    pub fn feature_flags(self) -> u8 {
        if self.enabled && self.model != Model::Xbox {
            2
        } else {
            0
        }
    }
    fn dualshock(self, kind: u8, caps: u16) -> bool {
        match (self.model, kind) {
            (Model::DualShock, _) | (Model::Auto, 2) => true,
            (Model::Xbox, _) | (Model::Auto, 1) => false,
            _ => (self.motion_as_ds4 && caps & 0x30 != 0) || (self.touch_as_ds4 && caps & 8 != 0),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Feedback {
    Rumble { index: u16, motors: [u8; 2] },
    // The shared protocol defines trigger feedback; Windows ViGEm has no producer.
    #[allow(dead_code)]
    RumbleTriggers {
        index: u16,
        left: u16,
        right: u16,
    },
    Light { index: u16, color: [u8; 3] },
    Motion { index: u16, kind: u8 },
    #[allow(dead_code)]
    AdaptiveTriggers {
        index: u16,
        event_flags: u8,
        type_left: u8,
        type_right: u8,
        left: [u8; 10],
        right: [u8; 10],
    },
}
impl Feedback {
    pub fn payload(self) -> (u16, [u8; 25], usize) {
        let mut bytes = [0; 25];
        match self {
            Self::Rumble {
                index,
                motors: [large, small],
            } => {
                bytes[..4].copy_from_slice(&0x00c0ffeeu32.to_le_bytes());
                bytes[4..6].copy_from_slice(&index.to_le_bytes());
                bytes[7] = large;
                bytes[9] = small;
                (0x010b, bytes, 10)
            }
            Self::Light { index, color } => {
                bytes[..2].copy_from_slice(&index.to_le_bytes());
                bytes[2..5].copy_from_slice(&color);
                (0x5502, bytes, 5)
            }
            Self::Motion { index, kind } => {
                bytes[..2].copy_from_slice(&index.to_le_bytes());
                bytes[2..4].copy_from_slice(&100u16.to_le_bytes());
                bytes[4] = kind;
                (0x5501, bytes, 5)
            }
            Self::RumbleTriggers { index, left, right } => {
                bytes[..2].copy_from_slice(&index.to_le_bytes());
                bytes[2..4].copy_from_slice(&left.to_le_bytes());
                bytes[4..6].copy_from_slice(&right.to_le_bytes());
                (0x5500, bytes, 6)
            }
            Self::AdaptiveTriggers {
                index,
                event_flags,
                type_left,
                type_right,
                left,
                right,
            } => {
                bytes[0..2].copy_from_slice(&index.to_le_bytes());
                bytes[2] = event_flags;
                bytes[3] = type_left;
                bytes[4] = type_right;
                bytes[5..15].copy_from_slice(&left);
                bytes[15..25].copy_from_slice(&right);
                (0x5503, bytes, 25)
            }
        }
    }
}

pub struct Gamepads {
    settings: Settings,
    worker: Option<Worker>,
}
impl Default for Gamepads {
    fn default() -> Self {
        Self::new(Settings::default())
    }
}
struct Worker {
    input: Option<mpsc::SyncSender<(usize, Event)>>,
    feedback: mpsc::Receiver<Feedback>,
    overflow: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.input.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Gamepads {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            worker: None,
        }
    }
    pub fn dispatch(&mut self, index: usize, event: Event) {
        if !self.settings.enabled || index >= MAX_PADS {
            return;
        }
        if self.worker.is_none() {
            if !matches!(event, Event::Arrive { .. } | Event::State(_)) {
                return;
            }
            let (input, pending) = mpsc::sync_channel(128);
            let (feedback, returned) = mpsc::channel();
            let overflow = Arc::new(AtomicBool::new(false));
            let reset = overflow.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let settings = self.settings;
            match thread::Builder::new()
                .name("piulink-gamepads".into())
                .spawn(move || run(settings, pending, feedback, reset, stopped))
            {
                Ok(thread) => {
                    self.worker = Some(Worker {
                        input: Some(input),
                        feedback: returned,
                        overflow,
                        stop,
                        thread: Some(thread),
                    })
                }
                Err(error) => {
                    eprintln!("Starting gamepad input: {error}");
                    return;
                }
            }
        }
        let worker = self.worker.as_ref().unwrap();
        match worker.input.as_ref().unwrap().try_send((index, event)) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                // Overflow should never leave a pressed button latched.
                worker.overflow.store(true, Ordering::Release);
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.worker.take();
            }
        }
    }
    pub fn feedback(&self) -> Option<Feedback> {
        self.worker.as_ref()?.feedback.try_recv().ok()
    }
}

enum Device {
    Xbox {
        target: TargetHandle<Xbox360, Ready>,
        notifications: Option<NotificationReceiver<X360Notification>>,
    },
    DualShock {
        target: TargetHandle<DualShock4, Ready>,
        notifications: Option<NotificationReceiver<Ds4Notification>>,
        state: Ds4Report,
        timestamp: Instant,
    },
}

struct Pad {
    device: Device,
    state: State,
    motors: [u8; 2],
    color: [u8; 3],
    hold: Option<Instant>,
    guide: Option<Instant>,
    back_released: bool,
    retry_at: Option<Instant>,
    gone: bool,
}

impl Pad {
    fn open(bus: &Client, ds4: bool) -> Result<Self> {
        let timeout = Duration::from_secs(1);
        let device = if ds4 {
            let target = bus
                .new_ds4_target()
                .plug()?
                .wait_for_ready_timeout(timeout)?;
            let notifications = target.register_notification().ok();
            Device::DualShock {
                target,
                notifications,
                state: Ds4Report::default(),
                timestamp: Instant::now(),
            }
        } else {
            let target = bus
                .new_x360_target()
                .plug()?
                .wait_for_ready_timeout(timeout)?;
            let notifications = target.register_notification().ok();
            Device::Xbox {
                target,
                notifications,
            }
        };
        Ok(Self {
            device,
            state: State::default(),
            motors: [0; 2],
            color: [0; 3],
            hold: None,
            guide: None,
            back_released: false,
            retry_at: None,
            gone: false,
        })
    }
    fn send(&mut self, settings: Settings, now: Instant) {
        let mut state = self.state;
        if self.back_released {
            state.buttons &= !BACK;
        }
        if self.guide.is_some() {
            state.buttons |= GUIDE;
        }
        let result = match &mut self.device {
            Device::Xbox { target, .. } => target.update(&report::x360(state)),
            Device::DualShock {
                target,
                state: ds4,
                timestamp,
                ..
            } => {
                ds4.state(
                    state,
                    settings.model == Model::DualShock && settings.back_as_touch,
                );
                ds4.report.timestamp = ds4.report.timestamp.wrapping_add(
                    (now.saturating_duration_since(*timestamp).as_nanos() / 5333) as u16,
                );
                *timestamp = now;
                target.update_ex(&ds4.report)
            }
        };
        match result {
            Ok(()) => self.retry_at = None,
            Err(ClientError::Bus(BusError::DeviceGone { .. })) => self.gone = true,
            Err(error) => {
                if self.retry_at.is_none() {
                    eprintln!("Sending Windows gamepad report: {error}");
                }
                self.retry_at = Some(now + Duration::from_millis(100));
            }
        }
    }
    fn apply(&mut self, event: Event, settings: Settings) {
        let now = Instant::now();
        match event {
            Event::State(state) => {
                if state.buttons & BACK == 0 {
                    self.back_released = false;
                    self.hold = None;
                } else if self.state.buttons & BACK == 0 {
                    self.hold = settings
                        .back_timeout
                        .and_then(|timeout| now.checked_add(timeout));
                }
                self.state = state;
            }
            _ => {
                let Device::DualShock { state, .. } = &mut self.device else {
                    return;
                };
                match event {
                    Event::Touch { kind, id, xy } => state.touch(kind, id, xy),
                    Event::Motion { kind, axes } => state.motion(kind, axes),
                    Event::Battery { kind, percentage } => state.battery(kind, percentage),
                    _ => return,
                }
            }
        }
        self.send(settings, now);
    }
    fn tick(&mut self, settings: Settings, now: Instant) {
        if self.hold.is_some_and(|when| now >= when) {
            self.hold = None;
            self.back_released = true;
            self.send(settings, now);
            self.guide = Some(now + Duration::from_millis(100));
            self.send(settings, now);
        }
        let release = self.guide.is_some_and(|when| now >= when);
        if release {
            self.guide = None;
        }
        let repeat = matches!(&self.device, Device::DualShock { timestamp, .. }
            if now.saturating_duration_since(*timestamp) >= Duration::from_millis(100));
        if release || repeat || self.retry_at.is_some_and(|when| now >= when) {
            self.send(settings, now);
        }
    }
    fn feedback(&mut self, index: u16, output: &mpsc::Sender<Feedback>) {
        for _ in 0..4 {
            let message = match &self.device {
                Device::Xbox { notifications, .. } => notifications
                    .as_ref()
                    .and_then(|rx| rx.try_recv().ok())
                    .map(|v| ([v.large_motor, v.small_motor], None)),
                Device::DualShock { notifications, .. } => notifications
                    .as_ref()
                    .and_then(|rx| rx.try_recv().ok())
                    .map(|v| {
                        (
                            [v.large_motor, v.small_motor],
                            Some([v.lightbar.red, v.lightbar.green, v.lightbar.blue]),
                        )
                    }),
            };
            let Some((motors, color)) = message else {
                break;
            };
            if motors != self.motors {
                let _ = output.send(Feedback::Rumble { index, motors });
                self.motors = motors;
            }
            if let Some(color) = color.filter(|color| *color != self.color) {
                let _ = output.send(Feedback::Light { index, color });
                self.color = color;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rumble_trigger_feedback_matches_sunshine_wire_data() {
        let (kind, bytes, len) = Feedback::RumbleTriggers {
            index: 0x1234,
            left: 0x5678,
            right: 0x9abc,
        }
        .payload();
        assert_eq!(kind, 0x5500);
        assert_eq!(len, 6);
        assert_eq!(&bytes[..len], &[0x34, 0x12, 0x78, 0x56, 0xbc, 0x9a]);
    }

    #[test]
    fn adaptive_trigger_feedback_matches_sunshine_wire_data() {
        let left = [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19];
        let right = [0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29];
        let (kind, bytes, len) = Feedback::AdaptiveTriggers {
            index: 0x1234,
            event_flags: 0x08,
            type_left: 0x01,
            type_right: 0x02,
            left,
            right,
        }
        .payload();
        assert_eq!(kind, 0x5503);
        assert_eq!(len, 25);
        assert_eq!(
            &bytes[..len],
            &[
                0x34, 0x12, 0x08, 0x01, 0x02, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
                0x19, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29
            ]
        );
    }

    #[test]
    fn windows_gamepad_options_use_the_same_list_for_configuration() {
        assert_eq!(SUPPORTED_MODELS.map(|(name, _)| name), ["auto", "x360", "ds4"]);
        for (name, expected) in SUPPORTED_MODELS {
            assert!(Settings::read(&format!("gamepad={name}")).model == expected);
        }
        for config in ["", "gamepad=X360", "gamepad=ds5", "gamepad=invalid"] {
            assert!(Settings::read(config).model == Model::Auto);
        }
    }

    #[link(name = "xinput")]
    unsafe extern "system" {
        fn XInputGetState(slot: u32, state: *mut XInputState) -> u32;
        fn XInputSetState(slot: u32, motors: *const [u16; 2]) -> u32;
    }
    #[repr(C)]
    #[derive(Default)]
    struct XInputState {
        sequence: u32,
        buttons: u16,
        triggers: [u8; 2],
        axes: [i16; 4],
    }
    fn state(slot: u32) -> Option<XInputState> {
        let mut state = XInputState::default();
        (unsafe { XInputGetState(slot, &mut state) } == 0).then_some(state)
    }
    fn until<T>(mut ready: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = ready() {
                return result;
            }
            assert!(
                Instant::now() < deadline,
                "Windows gamepad did not reach expected state"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[ignore = "requires the installed ViGEmBus driver and a free Windows XInput slot"]
    fn vi_gem_roundtrip_and_session_cleanup() {
        let free: Vec<_> = (0..4).filter(|&slot| state(slot).is_none()).collect();
        assert!(!free.is_empty());
        let mut gamepads = Gamepads::new(Settings::default());
        let input = State {
            buttons: 0x1000,
            triggers: [31, 97],
            sticks: [12345, -2345, 9, -125],
        };
        gamepads.dispatch(3, Event::State(input));
        let slot = until(|| {
            free.iter().copied().find(|&slot| {
                state(slot).is_some_and(|v| {
                    v.buttons == 0x1000 && v.triggers == input.triggers && v.axes == input.sticks
                })
            })
        });
        gamepads.dispatch(
            3,
            Event::Arrive {
                kind: 2,
                capabilities: 0x38,
            },
        );
        assert_eq!(unsafe { XInputSetState(slot, &[0x6a00, 0x3900]) }, 0);
        let _: () = until(|| match gamepads.feedback() {
            Some(Feedback::Rumble {
                index: 3,
                motors: [0x6a, 0x39],
            }) => Some(()),
            _ => None,
        });
        assert_eq!(unsafe { XInputSetState(slot, &[0, 0]) }, 0);
        let _: () = until(|| match gamepads.feedback() {
            Some(Feedback::Rumble {
                index: 3,
                motors: [0, 0],
            }) => Some(()),
            _ => None,
        });
        gamepads.dispatch(3, Event::Remove);
        until(|| state(slot).is_none().then_some(()));

        gamepads.dispatch(
            5,
            Event::Arrive {
                kind: 2,
                capabilities: 0x38,
            },
        );
        for expected in [1, 2] {
            let _: () = until(|| match gamepads.feedback() {
                Some(Feedback::Motion { index: 5, kind }) if kind == expected => Some(()),
                _ => None,
            });
        }
        gamepads.dispatch(
            5,
            Event::Touch {
                kind: 1,
                id: 7,
                xy: [0.35, 0.9],
            },
        );
        gamepads.dispatch(
            5,
            Event::Motion {
                kind: 2,
                axes: [35., -26., 45.],
            },
        );
        gamepads.dispatch(
            5,
            Event::Battery {
                kind: 3,
                percentage: 70,
            },
        );
        gamepads.dispatch(3, Event::State(input));
        let slot = until(|| {
            free.iter()
                .copied()
                .find(|&slot| state(slot).is_some_and(|v| v.axes == input.sticks))
        });
        drop(gamepads);
        until(|| state(slot).is_none().then_some(()));
    }
}

fn run(
    settings: Settings,
    queue: mpsc::Receiver<(usize, Event)>,
    output: mpsc::Sender<Feedback>,
    overflow: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let mut pads: [Option<Pad>; MAX_PADS] = std::array::from_fn(|_| None);
    let mut connection = None;
    let mut failed_until = None;
    while !stop.load(Ordering::Acquire) {
        if overflow.swap(false, Ordering::AcqRel) {
            pads.fill_with(|| None);
            while queue.try_recv().is_ok() {}
        }
        match queue.recv_timeout(Duration::from_millis(8)) {
            Ok((index, Event::Remove)) => {
                pads[index].take();
            }
            Ok((index, event)) => {
                let (attach, kind, capabilities) = match event {
                    Event::Arrive { kind, capabilities } => (true, kind, capabilities),
                    Event::State(_) => (true, 0, 0),
                    _ => (false, 0, 0),
                };
                let now = Instant::now();
                if attach && pads[index].is_none() && failed_until.is_none_or(|until| now >= until)
                {
                    let ds4 = settings.dualshock(kind, capabilities);
                    let opened = (|| -> Result<Pad> {
                        if connection.is_none() {
                            connection = Some(Client::connect()?);
                        }
                        Pad::open(connection.as_ref().unwrap(), ds4)
                    })();
                    match opened {
                        Ok(mut pad) => {
                            failed_until = None;
                            pad.send(settings, Instant::now());
                            pads[index] = Some(pad);
                            if ds4 {
                                for kind in [1, 2] {
                                    let _ = output.send(Feedback::Motion {
                                        index: index as u16,
                                        kind,
                                    });
                                }
                            }
                        }
                        Err(error) => {
                            if matches!(
                                error.downcast_ref::<ClientError>(),
                                Some(ClientError::Bus(BusError::DeviceGone { .. }))
                            ) {
                                pads.fill_with(|| None);
                                connection.take();
                            }
                            // A driver/PnP fault is isolated from desktop, audio, and keyboard.
                            eprintln!("Opening Windows gamepad: {error}");
                            failed_until = Some(Instant::now() + Duration::from_secs(1));
                        }
                    }
                }
                if let Some(pad) = &mut pads[index] {
                    pad.apply(event, settings);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let now = Instant::now();
        let mut reconnect = false;
        for (index, pad) in pads.iter_mut().enumerate() {
            if let Some(pad) = pad {
                pad.tick(settings, now);
                pad.feedback(index as u16, &output);
                reconnect |= pad.gone;
            }
        }
        if reconnect {
            pads.fill_with(|| None);
            connection.take();
        }
    }
}
