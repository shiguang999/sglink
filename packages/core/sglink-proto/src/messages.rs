// SPDX-License-Identifier: MPL-2.0
//! 协议 v0 的消息体（协议 §5、§7、§9）。

use serde::{Deserialize, Serialize};

use crate::{DeviceId, ErrorCode};

/// 消息类型名（信封的 `t` 字段）。
pub mod types {
    pub const HELLO: &str = "hello";
    pub const HELLO_UPDATE: &str = "hello.update";
    pub const PING: &str = "ping";
    pub const PONG: &str = "pong";
    pub const OK: &str = "ok";
    pub const ERROR: &str = "error";
    pub const STREAM: &str = "stream";
    pub const EVENT_BATTERY: &str = "event.battery";
    pub const EVENT_DEVICE: &str = "event.device";
    pub const EVENT_UPDATE: &str = "event.update";
    pub const DEVICE_RING: &str = "device.ring";
    pub const DEVICE_RING_STOPPED: &str = "device.ring_stopped";
    /// 请对端在用户允许的位置展示相应界面
    /// （docs/dev/protocol/v0.md §7.5）。仅发给声明了 `perm.ask` 能力的设备。
    pub const PERM_ASK: &str = "perm.ask";
    pub const UNLOCK_ENROLL: &str = "unlock.enroll";
    pub const UNLOCK_WRAPPED: &str = "unlock.wrapped";
    pub const UNLOCK_REQUEST: &str = "unlock.request";
    pub const UNLOCK_RELEASE: &str = "unlock.release";
    pub const UNLOCK_FROM_PHONE: &str = "unlock.from-phone";
    pub const UNLOCK_FORGET: &str = "unlock.forget";
    pub const LINUX_UNLOCK_ENROLL: &str = "unlock.linux.v1.enroll";
    pub const LINUX_UNLOCK_ENROLLED: &str = "unlock.linux.v1.enrolled";
    pub const LINUX_UNLOCK_SIGN: &str = "unlock.linux.v1.sign";
    pub const LINUX_UNLOCK_SIGNED: &str = "unlock.linux.v1.signed";
    pub const LINUX_UNLOCK_FORGET: &str = "unlock.linux.v1.forget";
    pub const LINUX_UNLOCK_CANCEL: &str = "unlock.linux.v1.cancel";

    pub const PAIR_REQUEST: &str = "pair.request";
    pub const PAIR_ACCEPT: &str = "pair.accept";
    pub const PAIR_COMMIT: &str = "pair.commit";
    pub const PAIR_NONCE: &str = "pair.nonce";
    pub const PAIR_REVEAL: &str = "pair.reveal";
    pub const PAIR_CONFIRM: &str = "pair.confirm";
    pub const PAIR_DONE: &str = "pair.done";
    pub const PAIR_REVOKE: &str = "pair.revoke";

    pub const NOTIFY_SNAPSHOT: &str = "notify.snapshot";
    pub const NOTIFY_POSTED: &str = "notify.posted";
    pub const NOTIFY_REMOVED: &str = "notify.removed";
    pub const NOTIFY_SYNC: &str = "notify.sync";
    /// PC → 手机：在收到新指令前不要再发任何内容，或继续发。
    pub const NOTIFY_HOLD: &str = "notify.hold";
    /// PC → 手机：PC 上隐藏的应用，它们的通知留在手机上。
    pub const NOTIFY_HIDE: &str = "notify.hide";

    /// 两台已配对设备之间聊天里输入的一条消息（#698）。
    pub const CHAT_MESSAGE: &str = "chat.message";
    /// 该聊天中的一条消息，由写它的设备修改。
    pub const CHAT_EDIT: &str = "chat.edit";
    /// 该聊天中的一条消息，由任一设备删除。
    pub const CHAT_DELETE: &str = "chat.delete";

    pub const CLIP_SET: &str = "clip.set";
    pub const NOTIFY_DISMISS: &str = "notify.dismiss";
    pub const NOTIFY_ACTION: &str = "notify.action";
    pub const MEDIA_STATE: &str = "media.state";
    pub const MEDIA_SYNC: &str = "media.sync";
    pub const MEDIA_COMMAND: &str = "media.command";
    pub const MEDIA_WATCH: &str = "media.watch";
    pub const MEDIA_FILE: &str = "media.file";
    pub const MEDIA_FILE_META: &str = "media.file.meta";
    pub const PC_POWER: &str = "pc.power";
    pub const PC_WAKE_INFO: &str = "pc.wake_info";
    pub const LINK_OPEN: &str = "link.open";
    pub const TASK_NOTIFY: &str = "task.notify";
    pub const PHOTOS_NEW: &str = "photos.new";
    pub const PHOTOS_ALBUMS: &str = "photos.albums";
    pub const PHOTOS_ALBUMS_LIST: &str = "photos.albums.list";
    pub const PHOTOS_LIST: &str = "photos.list";
    pub const PHOTOS_ITEMS: &str = "photos.items";
    pub const PHOTOS_THUMBS: &str = "photos.thumbs";
    pub const PHOTOS_THUMBS_LIST: &str = "photos.thumbs.list";
    pub const PHOTOS_GET: &str = "photos.get";
    pub const PHOTOS_SENDING: &str = "photos.sending";
    pub const PHOTOS_CHANGED: &str = "photos.changed";
    pub const PHOTOS_DELETE: &str = "photos.delete";
    pub const PHOTOS_DELETED: &str = "photos.deleted";
    pub const CALL_STATE: &str = "call.state";
    pub const CALL_ACTION: &str = "call.action";
    pub const CALL_LOG: &str = "call.log";
    pub const CALL_LOG_CHANGED: &str = "call.log.changed";
    pub const CALL_DIAL: &str = "call.dial";
    pub const CALL_SIMS: &str = "call.sims";
    pub const CALL_AUDIO_START: &str = "call.audio.start";
    pub const CALL_AUDIO_STOP: &str = "call.audio.stop";
    pub const CALL_AUDIO_TEST_START: &str = "call.audio.test.start";
    pub const CALL_AUDIO_TEST_STOP: &str = "call.audio.test.stop";
    pub const CONTACTS_LIST: &str = "contacts.list";
    pub const CONTACTS_CHANGED: &str = "contacts.changed";
    pub const SMS_THREADS: &str = "sms.threads";
    pub const SMS_MESSAGES: &str = "sms.messages";
    pub const SMS_SEND: &str = "sms.send";
    pub const SMS_PART: &str = "sms.part";
    pub const SMS_CHANGED: &str = "sms.changed";
    pub const SMS_SIMS: &str = "sms.sims";
    pub const SMS_MARK_READ: &str = "sms.mark_read";
    pub const SMS_MARK_UNREAD: &str = "sms.mark_unread";
    pub const SMS_DELETE: &str = "sms.delete";
    pub const MIRROR_START: &str = "mirror.start";
    pub const MIRROR_STOP: &str = "mirror.stop";
    pub const MIRROR_POWER: &str = "mirror.power";
    pub const MIRROR_ROTATE: &str = "mirror.rotate";
    pub const MIRROR_SOUND: &str = "mirror.sound";
    pub const MIRROR_VOLUME: &str = "mirror.volume";
    /// 手机 → PC：播放我的声音（#398）。PC 启动它的手机声音，
    /// 就像用户自己打开了一样；以 `ok` 应答。
    pub const MIRROR_LISTEN_ASK: &str = "mirror.listen.ask";
    pub const MIRROR_KEYFRAME: &str = "mirror.keyframe";
    pub const MIRROR_RESIZE: &str = "mirror.resize";
    pub const MIRROR_INPUT: &str = "mirror.input";
    pub const MIRROR_APPS: &str = "mirror.apps";
    /// PC → 手机：卸载这个应用（`AppUninstall`）；卸载完成后以 `ok` 应答。
    pub const MIRROR_APP_UNINSTALL: &str = "mirror.apps.uninstall";
    /// PC → 手机：对它的某个应用做一件事（`AppManage`，#762）；
    /// 手机确认完成后以 `ok` 应答。
    pub const MIRROR_APP_MANAGE: &str = "mirror.apps.manage";
    pub const MIRROR_NOTICE: &str = "mirror.notice";
    /// 手机 → PC：它的屏幕（发空的 `MirrorDisplays` 表示请求；用一条结果应答）。
    pub const MIRROR_DISPLAYS: &str = "mirror.displays";
    pub const MIRROR_WINDOWS: &str = "mirror.windows";
    pub const POINTER_ENTER: &str = "pointer.enter";
    pub const POINTER_MOVE: &str = "pointer.move";
    pub const POINTER_WHERE: &str = "pointer.where";
    pub const POINTER_LEAVE: &str = "pointer.leave";
    pub const REMOTE_CHECK: &str = "remote.check";
    pub const REMOTE_INPUT: &str = "remote.input";
    pub const PHONE_TOGGLES: &str = "phone.toggles";
    pub const PHONE_TOGGLE_SET: &str = "phone.toggle.set";
    pub const DECK_LAYOUT: &str = "deck.layout";
    pub const DECK_STATE: &str = "deck.state";
    pub const DECK_PRESS: &str = "deck.press";
    /// 向 PC 请求 Deck 磁贴的图片（#490）；以 [`DECK_IMAGE_DATA`] 应答。
    pub const DECK_IMAGE: &str = "deck.image";
    pub const DECK_IMAGE_DATA: &str = "deck.image.data";
    pub const PC_AUDIO_SET: &str = "pc.audio.set";
    pub const PC_RADIO_SET: &str = "pc.radio.set";
    pub const STORAGE_LIST: &str = "storage.list";
    pub const STORAGE_ENTRIES: &str = "storage.entries";
    pub const STORAGE_READ: &str = "storage.read";
    pub const STORAGE_READ_META: &str = "storage.read.meta";
    pub const STORAGE_WRITE: &str = "storage.write";
    pub const STORAGE_WRITE_ACCEPT: &str = "storage.write.accept";
    pub const STORAGE_WRITE_DONE: &str = "storage.write.done";
    pub const STORAGE_MKDIR: &str = "storage.mkdir";
    pub const STORAGE_RENAME: &str = "storage.rename";
    pub const STORAGE_DELETE: &str = "storage.delete";
    pub const STORAGE_CHANGED: &str = "storage.changed";
    pub const ELEVATED_USB_START: &str = "elevated.usb.start";
    pub const ELEVATED_USB_READY: &str = "elevated.usb.ready";
    pub const MIC_START: &str = "mic.start";
    pub const MIC_STOP: &str = "mic.stop";
    pub const DIAG_ASK: &str = "diag.ask";
    pub const DIAG_PART: &str = "diag.part";
    pub const DIAG_LOG: &str = "diag.log";
    pub const DIAG_LINK_ASK: &str = "diag.link.ask";
    pub const DIAG_LINK_DONE: &str = "diag.link.done";
    pub const WEBCAM_START: &str = "webcam.start";
    pub const WEBCAM_STOP: &str = "webcam.stop";
    pub const WEBCAM_KEYFRAME: &str = "webcam.keyframe";
    pub const WEBCAM_OK: &str = "webcam.ok";
    pub const CAMERA_CAPTURE_REQUEST: &str = "camera.capture.request";
    pub const CAMERA_CAPTURE_OK: &str = "camera.capture.ok";
    pub const CAMERA_CAPTURE_CANCEL: &str = "camera.capture.cancel";
    pub const FILES_RESUME: &str = "files.resume";
    pub const FILES_CANCEL: &str = "files.cancel";
    pub const WAKE_RELAY: &str = "wake.relay";
    pub const AUDIO_PCM: &str = "audio.pcm";
}

/// 这是什么类型的设备。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Phone,
    Tablet,
    Desktop,
    Laptop,
    #[serde(other)]
    Unknown,
}

/// 设备的电源等级（见 PLAN.md §4.6）。台式机报 `NotApplicable`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerLevel {
    Basic,
    Assist,
    Elevated,
    #[serde(rename = "n/a")]
    NotApplicable,
    /// 未知值（例如来自更新的对端）按 Basic 处理。
    #[serde(other)]
    Unknown,
}

impl PowerLevel {
    /// 用于能力决策的等级。
    pub fn effective(self) -> PowerLevel {
        match self {
            PowerLevel::Unknown => PowerLevel::Basic,
            other => other,
        }
    }
}

/// 实测显示几何的限值（`DeviceInfo.screen`，协议 §5.1）。
pub mod screen_limits {
    pub const VERSION: u32 = 1;
    pub const MIN_ASPECT: f32 = 0.2;
    pub const MAX_ASPECT: f32 = 5.0;
    pub const MAX_CORNER_RADIUS: f32 = 0.5;
    pub const MAX_CUTOUTS: usize = 8;
    pub const MAX_CUTOUT_PATH_BYTES: usize = 4096;
}

fn approx_eq_f32(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits() || (a - b).abs() <= 1e-5
}

fn round_norm(v: f32) -> f32 {
    (v * 10000.0).round() / 10000.0
}

/// 直立竖屏显示上的规范化 `[0.0, 1.0]` 包围矩形。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ScreenRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl PartialEq for ScreenRect {
    fn eq(&self, other: &Self) -> bool {
        approx_eq_f32(self.x, other.x)
            && approx_eq_f32(self.y, other.y)
            && approx_eq_f32(self.w, other.w)
            && approx_eq_f32(self.h, other.h)
    }
}

impl ScreenRect {
    pub fn sanitized(self) -> Option<Self> {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.w.is_finite()
            || !self.h.is_finite()
            || self.w <= 0.0
            || self.h <= 0.0
        {
            return None;
        }
        let x = round_norm(self.x.clamp(0.0, 1.0));
        let y = round_norm(self.y.clamp(0.0, 1.0));
        let w = round_norm(self.w.clamp(0.0, (1.0 - x).max(0.0)));
        let h = round_norm(self.h.clamp(0.0, (1.0 - y).max(0.0)));
        (w > 0.0 && h > 0.0).then_some(Self { x, y, w, h })
    }
}

/// 规范化的圆角半径 `[tl, tr, br, bl]`，以直立屏幕宽度为基准的比例（`0.0..=0.5`）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ScreenCorners {
    pub tl: f32,
    pub tr: f32,
    pub br: f32,
    pub bl: f32,
}

impl PartialEq for ScreenCorners {
    fn eq(&self, other: &Self) -> bool {
        approx_eq_f32(self.tl, other.tl)
            && approx_eq_f32(self.tr, other.tr)
            && approx_eq_f32(self.br, other.br)
            && approx_eq_f32(self.bl, other.bl)
    }
}

impl ScreenCorners {
    pub fn sanitized(self) -> Option<Self> {
        if !self.tl.is_finite()
            || !self.tr.is_finite()
            || !self.br.is_finite()
            || !self.bl.is_finite()
        {
            return None;
        }
        Some(Self {
            tl: round_norm(self.tl.clamp(0.0, screen_limits::MAX_CORNER_RADIUS)),
            tr: round_norm(self.tr.clamp(0.0, screen_limits::MAX_CORNER_RADIUS)),
            br: round_norm(self.br.clamp(0.0, screen_limits::MAX_CORNER_RADIUS)),
            bl: round_norm(self.bl.clamp(0.0, screen_limits::MAX_CORNER_RADIUS)),
        })
    }
}

/// 手机或平板的实测正面显示几何（`DeviceInfo.screen`，协议 §5.1）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenShape {
    /// schema 版本（当前为 `1`）。
    pub v: u32,
    /// 直立显示的宽高比（`width / height`，如 9:20 为 `0.45`）。
    pub aspect: f32,
    /// 实测圆角半径，以屏幕宽度为基准的比例（API 31+ 的 `Display.getRoundedCorner()`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corners: Option<ScreenCorners>,
    /// 实测的刘海/挖孔包围框（`DisplayCutout.getBoundingRects()`，规范化 `0.0..=1.0`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cutouts: Vec<ScreenRect>,
    /// 实测的刘海/挖孔矢量路径（API 31+ 的 `DisplayCutout.getCutoutPath()`，`0.0..=1.0` 的规范化 SVG 路径）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cutout_path: Option<String>,
}

impl PartialEq for ScreenShape {
    fn eq(&self, other: &Self) -> bool {
        self.v == other.v
            && approx_eq_f32(self.aspect, other.aspect)
            && self.corners == other.corners
            && self.cutouts == other.cutouts
            && self.cutout_path == other.cutout_path
    }
}

impl ScreenShape {
    pub fn sanitized(self) -> Option<Self> {
        if self.v != screen_limits::VERSION
            || !self.aspect.is_finite()
            || !(screen_limits::MIN_ASPECT..=screen_limits::MAX_ASPECT).contains(&self.aspect)
        {
            return None;
        }
        let cutout_path = self.cutout_path.and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.len() > screen_limits::MAX_CUTOUT_PATH_BYTES {
                return None;
            }
            let valid_chars = trimmed.chars().all(|c| {
                c.is_ascii_digit()
                    || c.is_ascii_whitespace()
                    || matches!(
                        c,
                        'M' | 'L'
                            | 'H'
                            | 'V'
                            | 'C'
                            | 'S'
                            | 'Q'
                            | 'T'
                            | 'A'
                            | 'Z'
                            | 'm'
                            | 'l'
                            | 'h'
                            | 'v'
                            | 'c'
                            | 's'
                            | 'q'
                            | 't'
                            | 'a'
                            | 'z'
                            | '.'
                            | '-'
                            | '+'
                            | ','
                    )
            });
            valid_chars.then(|| trimmed.to_owned())
        });
        let cutouts = self
            .cutouts
            .into_iter()
            .filter_map(ScreenRect::sanitized)
            .take(screen_limits::MAX_CUTOUTS)
            .collect();
        Some(Self {
            v: screen_limits::VERSION,
            aspect: round_norm(self.aspect),
            corners: self.corners.and_then(ScreenCorners::sanitized),
            cutouts,
            cutout_path,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    pub kind: DeviceKind,
    pub os: String,
    pub os_ver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 可选的 ARGB 种子色，用于 Material You 同步。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<u32>,
    /// 可选的手机/平板实测正面显示几何。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<ScreenShape>,
    /// 在应用重装后仍能识别同一台物理设备（每次重装会生成新的身份密钥），
    /// 这样重新配对的设备会替换旧条目，而不会重复出现。
    /// 是加盐哈希，绝不是原始平台 ID；见 `install_id_from`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_id: Option<String>,
}

/// 设备名称或型号的最大字符数。
pub const MAX_DEVICE_NAME_CHARS: usize = 64;
/// 设备操作系统名称或版本的最大字符数。
pub const MAX_DEVICE_OS_CHARS: usize = 32;

/// 对 `text` 去掉控制字符和会打乱文字顺序的不可见字符
/// （否则名字可能显示成反向或伪装的样子），再截断到
/// `max_chars` 并去除首尾空白。
fn clean_device_text(text: &str, max_chars: usize) -> String {
    let is_direction_mark = |c: char| matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let clean: String = text
        .chars()
        .filter(|c| !c.is_control() && !is_direction_mark(*c))
        .take(max_chars)
        .collect();
    clean.trim().to_owned()
}

impl DeviceInfo {
    /// 另一台设备对自己的描述，已处理为可安全存储与展示。
    pub fn sanitized(mut self) -> Self {
        self.name = clean_device_text(&self.name, MAX_DEVICE_NAME_CHARS);
        self.os = clean_device_text(&self.os, MAX_DEVICE_OS_CHARS);
        self.os_ver = clean_device_text(&self.os_ver, MAX_DEVICE_OS_CHARS);
        self.model = self
            .model
            .map(|m| clean_device_text(&m, MAX_DEVICE_NAME_CHARS))
            .filter(|m| !m.is_empty());
        self.screen = self.screen.and_then(ScreenShape::sanitized);
        self.install_id = self.install_id.filter(|id| is_valid_install_id(id));
        self
    }
}

/// 十六进制形式的安装 ID 长度（128 位）。
pub const INSTALL_ID_LEN: usize = 32;

/// `id` 是否为格式正确的安装 ID：小写十六进制，长度 [`INSTALL_ID_LEN`]。
pub fn is_valid_install_id(id: &str) -> bool {
    id.len() == INSTALL_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub proto: u32,
    pub min: u32,
    pub app: String,
    pub device: DeviceInfo,
    #[serde(default)]
    pub caps: Vec<String>,
    pub power: PowerLevel,
    /// 发送方的 LocalSend 证书指纹（当它能应答 LocalSend 时），
    /// 以便接收方把它排除在 LocalSend 附近列表之外：
    /// 它已经作为已配对设备可达。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub localsend: Option<String>,
}

impl Hello {
    /// 当 [`Hello::localsend`] 看起来像证书指纹（十六进制，LocalSend 写
    /// SHA-256 的方式）时返回它，否则返回空。
    pub fn localsend_fingerprint(&self) -> Option<&str> {
        self.localsend
            .as_deref()
            .filter(|f| (16..=128).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_hexdigit()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HelloUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<PowerLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceInfo>,
    /// 发送方对接收方开启的每设备开关（名称见
    /// `DEVICE_TOGGLES`），以便接收方显示发送方那边
    /// 有什么在等待。0.1.7 之前版本的应用没有这个字段：此时接收方无从得知。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allows: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ping {
    /// 发送方的单调时钟，毫秒。
    pub ts: u64,
}

/// 回显对应 ping 的 `ts`。
pub type Pong = Ping;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Battery {
    pub level: u8,
    pub charging: bool,
    /// "ac"、"usb" 或 "wireless"。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugged: Option<String>,
    /// 充电时预计充满的分钟数（`BatteryManager.computeChargeTimeRemaining()`），已知时给出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_in: Option<u16>,
    /// 蜂窝信号强度（`0..=4` 格），已知时给出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_bars: Option<u8>,
    /// 蜂窝网络代际/类型（`"5G"`、`"LTE"`、`"4G"`、`"3G"`、`"2G"`），已知时给出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_type: Option<String>,
    /// Wi-Fi 信号强度（`0..=4` 格），连接 Wi-Fi 且已知时给出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wifi_bars: Option<u8>,
}

impl Battery {
    pub fn sanitized(mut self) -> Self {
        self.level = self.level.min(100);
        if !self.charging {
            self.full_in = None;
        } else if let Some(mins) = self.full_in
            && (mins == 0 || mins > 24 * 60)
        {
            self.full_in = None;
        }
        self.cell_bars = self.cell_bars.map(|b| b.min(4));
        self.cell_type = clean_text(
            self.cell_type
                .map(|s| s.chars().filter(|c| !c.is_control()).collect()),
            8,
        );
        self.wifi_bars = self.wifi_bars.map(|b| b.min(4));
        self.plugged = self
            .plugged
            .filter(|p| matches!(p.as_str(), "ac" | "usb" | "wireless"));
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ring {
    pub on: bool,
    /// 在重连之间标识同一个请求。较旧的对端只读取 `on`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingStopped {
    pub token: u64,
}

/// `perm.ask`：在接收设备上打开用户为 `what` 配置允许的
/// 位置（docs/dev/protocol/v0.md §7.5）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermAsk {
    /// `"power"`、`"permission:<id>"`（Android 权限，如
    /// `permission:contacts`）或 `"allow:<toggle>"`（接收方对发送方
    /// 关闭的每设备开关，如 `allow:storage`）。
    pub what: String,
}

impl PermAsk {
    /// 设备处理 `perm.ask` 时所需的能力。
    pub const CAP: &'static str = "perm.ask";
    const MAX_LEN: usize = 64;

    /// `what` 是否格式正确：必须是三种形式之一，且名为
    /// 小写 `[a-z0-9_]`。接收方忽略其它任何值。
    pub fn is_valid(&self) -> bool {
        let name = |n: &str| {
            !n.is_empty()
                && n.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        };
        self.what.len() <= Self::MAX_LEN
            && (self.what == "power"
                || self.what.strip_prefix("permission:").is_some_and(name)
                || self.what.strip_prefix("allow:").is_some_and(name))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
}

/// 每条非控制流的第一帧。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamHeader {
    pub svc: String,
    pub op: String,
    pub v: u32,
}

/// 空的消息体（`{}`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Empty {}

// ---- 配对（协议 §9） ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairRequest {
    pub device: DeviceInfo,
    #[serde(with = "serde_bytes")]
    pub proof: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairAccept {
    pub device: DeviceInfo,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairCommit {
    pub device: DeviceInfo,
    #[serde(with = "serde_bytes")]
    pub c: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairNonce {
    pub device: DeviceInfo,
    #[serde(rename = "nB", with = "serde_bytes")]
    pub n_b: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairReveal {
    #[serde(rename = "nA", with = "serde_bytes")]
    pub n_a: Vec<u8>,
}

// ---- 通知（docs/dev/protocol/notifications.md） ----

/// 通知规范（§2）中的大小限制；发送方与接收方
/// 都通过 [`Notification::sanitized`] 强制执行。
pub mod notify_limits {
    pub const KEY_BYTES: usize = 256;
    pub const ACTION_ID_BYTES: usize = 64;
    pub const TITLE_CHARS: usize = 256;
    pub const TEXT_CHARS: usize = 4096;
    pub const ACTION_TITLE_CHARS: usize = 64;
    pub const ACTIONS: usize = 5;
    pub const ICON_BYTES: usize = 64 * 1024;
    pub const IMAGE_BYTES: usize = 160 * 1024;
    pub const SNAPSHOT_ITEMS: usize = 100;
    pub const LIVE_VERSION: u32 = 1;
    pub const CHIP_CHARS: usize = 32;
    pub const SEGMENTS: usize = 16;
    pub const POINTS: usize = 16;
    pub const CONVERSATION_VERSION: u32 = 1;
    pub const CONVERSATION_MESSAGES: usize = 25;
    pub const SENDER_CHARS: usize = 128;
    pub const AVATAR_BYTES: usize = 16 * 1024;
    /// `notify.hide` 列表中的应用数上限。
    pub const HIDDEN_APPS: usize = 1024;
}

fn default_live_v() -> u32 {
    notify_limits::LIVE_VERSION
}

fn default_conversation_v() -> u32 {
    notify_limits::CONVERSATION_VERSION
}

/// 分段进度条的一个分段（Android 16+ 的 `Notification.ProgressStyle.Segment`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSegment {
    /// 本分段的相对长度（`> 0`）。
    pub length: u32,
    /// 可选的 RGB/ARGB 颜色；使用默认主题色时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
}

/// 进度条上的一个里程碑点（Android 16+ 的 `Notification.ProgressStyle.Point`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivePoint {
    /// 在 `0..=max` 中的位置。
    pub position: u32,
    /// 可选的 RGB/ARGB 颜色；使用默认主题色时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
}

/// 镜像通知上的 Live Update 元数据（`docs/dev/protocol/notifications.md` §2.2）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationLive {
    /// schema 版本（当前为 `1`）。
    #[serde(default = "default_live_v")]
    pub v: u32,
    /// 当前进度（`0..=max`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u32>,
    /// 最大进度（有确定进度时 `> 0`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    /// 进度不确定时为 true。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indeterminate: bool,
    /// 简短的关键状态标签文本（`Notification.getShortCriticalText()`，如 `"5 min"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    /// Android 16 `ProgressStyle` 进度条的可选分段。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<LiveSegment>,
    /// Android 16 `ProgressStyle` 进度条的可选里程碑点。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<LivePoint>,
    /// 当通知相对 `Notification.when`（Unix 毫秒）显示实时计时/倒计时
    /// （`EXTRA_SHOW_CHRONOMETER`）时为 true。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chronometer: bool,
    /// 计时器朝向 `Notification.when` 倒计时（`EXTRA_CHRONOMETER_COUNT_DOWN`）时为 true。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub countdown: bool,
}

impl Default for NotificationLive {
    fn default() -> Self {
        Self {
            v: notify_limits::LIVE_VERSION,
            progress: None,
            max: None,
            indeterminate: false,
            chip: None,
            segments: Vec::new(),
            points: Vec::new(),
            chronometer: false,
            countdown: false,
        }
    }
}

/// 绝不把 `chip` 文本打印到日志（协议 v0 §11）。
impl std::fmt::Debug for NotificationLive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationLive")
            .field("v", &self.v)
            .field("has_chip", &self.chip.is_some())
            .field("progress", &self.progress)
            .field("max", &self.max)
            .field("indeterminate", &self.indeterminate)
            .field("segments", &self.segments.len())
            .field("points", &self.points.len())
            .field("chronometer", &self.chronometer)
            .field("countdown", &self.countdown)
            .finish()
    }
}

impl NotificationLive {
    /// 应用限制，并丢弃未知 schema 版本（`v != 1`）或空元数据。
    pub fn sanitized(mut self) -> Option<Self> {
        use notify_limits::*;
        if self.v != LIVE_VERSION {
            return None;
        }
        self.chip = clean_text(
            self.chip
                .map(|s| s.chars().filter(|c| !c.is_control()).collect()),
            CHIP_CHARS,
        );
        self.segments.retain(|s| s.length > 0);
        self.segments.truncate(SEGMENTS);
        self.points.truncate(POINTS);
        if self.indeterminate {
            self.progress = None;
            self.max = None;
            self.segments.clear();
            self.points.clear();
        } else {
            if !self.segments.is_empty() && self.max.unwrap_or(0) == 0 {
                let sum = self
                    .segments
                    .iter()
                    .map(|s| s.length)
                    .fold(0u32, u32::saturating_add);
                if sum > 0 {
                    self.max = Some(sum);
                }
            }
            if self.max == Some(0) {
                self.max = None;
                self.progress = None;
            }
            if let Some(max) = self.max {
                self.progress = Some(self.progress.unwrap_or(0).min(max));
                self.points.retain(|p| p.position <= max);
            } else {
                self.progress = None;
                self.points.clear();
            }
        }
        if !self.chronometer {
            self.countdown = false;
        }
        if self.progress.is_none()
            && self.max.is_none()
            && !self.indeterminate
            && self.chip.is_none()
            && self.segments.is_empty()
            && self.points.is_empty()
            && !self.chronometer
        {
            return None;
        }
        Some(self)
    }
}

/// `Notification.MessagingStyle` 会话中的一条消息（`docs/dev/protocol/notifications.md` §2.3）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationChatMessage {
    /// 发送方显示名（手机用户自己发送时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    /// 消息文本。
    pub text: String,
    /// 消息时间戳，Unix 毫秒。
    pub time: i64,
    /// 当消息由手机用户发送时为 true（`MessagingStyle.user` 或 `Person == null`）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub self_sent: bool,
    /// 可选的发送方头像（JPEG/PNG，至多 [`notify_limits::AVATAR_BYTES`]）。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub avatar: Option<Vec<u8>>,
}

/// 绝不打印发送方姓名或消息文本（协议 v0 §11）。
impl std::fmt::Debug for NotificationChatMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationChatMessage")
            .field("time", &self.time)
            .field("self_sent", &self.self_sent)
            .field("has_avatar", &self.avatar.is_some())
            .finish_non_exhaustive()
    }
}

/// 镜像通知上的 `Notification.MessagingStyle` 会话元数据（`docs/dev/protocol/notifications.md` §2.3）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationConversation {
    /// schema 版本（当前为 `1`）。
    #[serde(default = "default_conversation_v")]
    pub v: u32,
    /// 会话标题（群名或 1:1 联系人名）。
    pub title: String,
    /// `MessagingStyle.isGroupConversation` 为 true 时为 true。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub group: bool,
    /// 会话或联系人头像（JPEG/PNG，至多 [`notify_limits::AVATAR_BYTES`]）。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub avatar: Option<Vec<u8>>,
    /// 按时间顺序排列的消息（最早的在前，至多 [`notify_limits::CONVERSATION_MESSAGES`]）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<NotificationChatMessage>,
}

/// 绝不打印会话标题或消息（协议 v0 §11）。
impl std::fmt::Debug for NotificationConversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationConversation")
            .field("v", &self.v)
            .field("group", &self.group)
            .field("messages", &self.messages.len())
            .field("has_avatar", &self.avatar.is_some())
            .finish_non_exhaustive()
    }
}

impl NotificationConversation {
    /// 应用限制，并丢弃未知 schema 版本（`v != 1`）或空会话。
    pub fn sanitized(mut self) -> Option<Self> {
        use notify_limits::*;
        if self.v != CONVERSATION_VERSION {
            return None;
        }
        self.title = clean_text(Some(self.title), TITLE_CHARS)?;
        if self
            .avatar
            .as_ref()
            .is_some_and(|a| a.is_empty() || a.len() > AVATAR_BYTES)
        {
            self.avatar = None;
        }
        let mut cleaned = Vec::with_capacity(self.messages.len().min(CONVERSATION_MESSAGES));
        let skip = self.messages.len().saturating_sub(CONVERSATION_MESSAGES);
        for mut m in self.messages.into_iter().skip(skip) {
            let Some(text) = clean_text(Some(m.text), TEXT_CHARS) else {
                continue;
            };
            m.text = text;
            m.sender = if m.self_sent {
                None
            } else {
                clean_text(m.sender, SENDER_CHARS)
            };
            if m.avatar
                .as_ref()
                .is_some_and(|a| a.is_empty() || a.len() > AVATAR_BYTES)
            {
                m.avatar = None;
            }
            cleaned.push(m);
        }
        if cleaned.is_empty() {
            return None;
        }
        self.messages = cleaned;
        Some(self)
    }
}

/// 通知上的一个按钮。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationAction {
    /// 对 PC 不透明的 ID。
    pub id: String,
    pub title: String,
    /// 支持输入文本：显示为内联回复框。
    #[serde(default)]
    pub reply: bool,
}

/// 一条手机通知，镜像到 PC 的样子。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// 手机为它分配的 ID。
    pub key: String,
    /// 包名，如 "com.whatsapp"。
    pub app: String,
    /// 用户可见的应用名。
    pub app_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 第二行，例如会话或账号名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    /// 发布时间，Unix 毫秒。
    pub when: i64,
    #[serde(default)]
    pub actions: Vec<NotificationAction>,
    /// 在手机上没有声音、没有弹窗地到达。
    #[serde(default)]
    pub silent: bool,
    /// 手机不允许忽略它（常驻，或标记为不可清除）：
    /// “全部清除”不会移除它，它本身也没有关闭按钮。旧版手机
    /// 没有这个字段，按可关闭处理。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ongoing: bool,
    /// 应用的图标（PNG），每个会话中在应用的第一条
    /// 通知里发送。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub icon: Option<Vec<u8>>,
    /// 它展示的图片（消息里的照片、大图），JPEG。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub image: Option<Vec<u8>>,
    /// Live Update 元数据（持续进度、计时器，或 Android 16 Live Update）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<NotificationLive>,
    /// `Notification.MessagingStyle` 会话元数据（RCS、WhatsApp、Telegram、Signal 等）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<NotificationConversation>,
}

/// 绝不打印内容：通知文本不得进入日志（协议
/// v0 §11).
impl std::fmt::Debug for Notification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notification")
            .field("app", &self.app)
            .field("actions", &self.actions.len())
            .field("silent", &self.silent)
            .field("live", &self.live.is_some())
            .field("conversation", &self.conversation.is_some())
            .finish_non_exhaustive()
    }
}

fn truncate_chars(s: &mut String, max: usize) {
    if let Some((cut, _)) = s.char_indices().nth(max) {
        s.truncate(cut);
    }
}

fn clean_text(s: Option<String>, max: usize) -> Option<String> {
    let mut s = s?.trim().to_owned();
    truncate_chars(&mut s, max);
    (!s.is_empty()).then_some(s)
}

impl Notification {
    /// 应用规范的限制：截断文本，丢弃多余的动作、
    /// 过大的图标和格式错误的动作。如果通知根本无法展示
    /// （没有 key，或既没有标题也没有文本），返回 `None`。
    pub fn sanitized(mut self) -> Option<Notification> {
        use notify_limits::*;
        if self.key.is_empty() || self.key.len() > KEY_BYTES {
            return None;
        }
        self.title = clean_text(self.title, TITLE_CHARS);
        self.text = clean_text(self.text, TEXT_CHARS);
        self.sub = clean_text(self.sub, TITLE_CHARS);
        self.live = self.live.and_then(NotificationLive::sanitized);
        self.conversation = self
            .conversation
            .and_then(NotificationConversation::sanitized);
        if self.title.is_none() && self.text.is_none() && self.conversation.is_none() {
            return None;
        }
        if self.title.is_none()
            && let Some(conv) = &self.conversation
        {
            self.title = Some(conv.title.clone());
        }
        if self.text.is_none()
            && let Some(conv) = &self.conversation
            && let Some(last) = conv.messages.last()
        {
            self.text = Some(last.text.clone());
        }
        truncate_chars(&mut self.app, TITLE_CHARS);
        truncate_chars(&mut self.app_name, TITLE_CHARS);
        self.actions.retain_mut(|a| {
            truncate_chars(&mut a.title, ACTION_TITLE_CHARS);
            !a.id.is_empty() && a.id.len() <= ACTION_ID_BYTES && !a.title.trim().is_empty()
        });
        self.actions.truncate(ACTIONS);
        if self
            .icon
            .as_ref()
            .is_some_and(|i| i.is_empty() || i.len() > ICON_BYTES)
        {
            self.icon = None;
        }
        if self
            .image
            .as_ref()
            .is_some_and(|i| i.is_empty() || i.len() > IMAGE_BYTES)
        {
            self.image = None;
        }
        Some(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifySnapshot {
    pub items: Vec<Notification>,
}

/// 两台已配对设备之间的聊天（#698，docs/dev/protocol/chat.md）。
pub mod chat {
    /// 接收 `chat.message`、`chat.edit` 和 `chat.delete`。
    pub const CAP: &str = "chat.messages";
    /// 一条消息的 ID：至多 64 个 ASCII 字母、数字和 `-`。
    pub const ID_BYTES: usize = 64;
    /// 一条消息的文本。
    pub const TEXT_CHARS: usize = 8192;

    pub(crate) fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= ID_BYTES
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }

    pub(crate) fn valid_text(text: &str) -> bool {
        !text.trim().is_empty() && text.chars().count() <= TEXT_CHARS
    }
}

/// `chat.message` 的消息体：一条消息，由写它的作者指定 ID。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub text: String,
}

impl ChatMessage {
    pub fn is_valid(&self) -> bool {
        chat::valid_id(&self.id) && chat::valid_text(&self.text)
    }
}

/// `chat.edit` 的消息体：一条消息的新文本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatEdit {
    pub id: String,
    pub text: String,
}

impl ChatEdit {
    pub fn is_valid(&self) -> bool {
        chat::valid_id(&self.id) && chat::valid_text(&self.text)
    }
}

/// `chat.delete` 的消息体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatDelete {
    pub id: String,
}

impl ChatDelete {
    pub fn is_valid(&self) -> bool {
        chat::valid_id(&self.id)
    }
}

/// `notify.hide` 的消息体：PC 上隐藏的应用（包名），
/// 它们的通知由手机自己保留。每次都发完整列表；
/// 发空列表则全部恢复发送。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyHide {
    pub apps: Vec<String>,
}

impl NotifyHide {
    /// 符合规范限制的列表：名称与通知的 `app` 一样
    /// （1 到 256 个字符，不含控制字符），至多
    /// [`notify_limits::HIDDEN_APPS`] 个，且不重复。
    pub fn sanitized(self) -> std::collections::BTreeSet<String> {
        use notify_limits::*;
        self.apps
            .into_iter()
            .filter(|app| {
                !app.is_empty()
                    && app.chars().count() <= TITLE_CHARS
                    && !app.chars().any(char::is_control)
            })
            .take(HIDDEN_APPS)
            .collect()
    }
}

/// `notify.hold` 的消息体。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyHold {
    pub held: bool,
}

/// `notify.removed` 与 `notify.dismiss` 的消息体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyKey {
    pub key: String,
}

/// `notify.action` 的消息体。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyAction {
    pub key: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
}

impl std::fmt::Debug for NotifyAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotifyAction")
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

// ---- 媒体（docs/dev/protocol/media.md） ----

/// docs/dev/protocol/media.md 中的限制。
pub mod media_limits {
    pub const PLAYERS: usize = 8;
    pub const ID_BYTES: usize = 256;
    pub const TEXT_CHARS: usize = 256;
    pub const ART_KEY_BYTES: usize = 64;
    pub const ART_BYTES: usize = 256 * 1024;
}

/// 播放器可以被要求执行的动作（`MediaPlayer::actions`、
/// `MediaCommand::action`）。
pub mod media_actions {
    pub const PLAY: &str = "play";
    pub const PAUSE: &str = "pause";
    pub const NEXT: &str = "next";
    pub const PREVIOUS: &str = "previous";
    pub const SEEK: &str = "seek";
    pub const ALL: &[&str] = &[PLAY, PAUSE, NEXT, PREVIOUS, SEEK];
}

/// 某台设备上正在播放（或暂停）的媒体。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPlayer {
    /// 该设备为播放器分配的 ID，在它存在期间保持稳定（例如
    /// 应用的包名）。
    pub id: String,
    /// 用户可见的应用名。
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default)]
    pub playing: bool,
    /// 时长，毫秒。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<u64>,
    /// 发送时的播放位置，毫秒；在 `playing` 期间
    /// 它会随真实时间前进。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u64>,
    /// 它支持的命令，取自 [`media_actions`]。
    #[serde(default)]
    pub actions: Vec<String>,
    /// 标识封面图；相同的 key 表示同一张图。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art_key: Option<String>,
    /// 封面图（JPEG 或 PNG），每个 key 每个会话只发送一次。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub art: Option<Vec<u8>>,
}

/// 绝不打印正在播放的内容（协议 v0 §11）。
impl std::fmt::Debug for MediaPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaPlayer")
            .field("id", &self.id)
            .field("playing", &self.playing)
            .field("actions", &self.actions)
            .finish_non_exhaustive()
    }
}

impl MediaPlayer {
    /// 应用规范的限制。如果无法展示（没有 ID，或
    /// 没有可展示的信息），返回 `None`。
    pub fn sanitized(mut self) -> Option<MediaPlayer> {
        use media_limits::*;
        if self.id.is_empty() || self.id.len() > ID_BYTES {
            return None;
        }
        truncate_chars(&mut self.app, TEXT_CHARS);
        self.title = clean_text(self.title, TEXT_CHARS);
        self.artist = clean_text(self.artist, TEXT_CHARS);
        self.album = clean_text(self.album, TEXT_CHARS);
        if self.title.is_none() && self.app.trim().is_empty() {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        self.actions
            .retain(|a| media_actions::ALL.contains(&a.as_str()) && seen.insert(a.clone()));
        if let (Some(position), Some(duration)) = (self.position, self.duration) {
            self.position = Some(position.min(duration));
        }
        if self
            .art_key
            .as_ref()
            .is_some_and(|k| k.is_empty() || k.len() > ART_KEY_BYTES)
        {
            self.art_key = None;
        }
        if self.art_key.is_none()
            || self
                .art
                .as_ref()
                .is_some_and(|a| a.is_empty() || a.len() > ART_BYTES)
        {
            self.art = None;
        }
        Some(self)
    }
}

/// `media.state` 的消息体：所有播放器，最相关的在前。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaState {
    pub players: Vec<MediaPlayer>,
}

/// `media.command` 的消息体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCommand {
    pub player: String,
    pub action: String,
    /// 用于 `seek`：跳到哪，毫秒。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u64>,
}

/// 在手机上播放（`docs/dev/protocol/media.md` §4）。
pub mod media_watch {
    /// 由把 PC 的播放流展示到手机的设备提供。
    pub const WATCH: &str = "media.watch";
    /// 由可按请求流式发送播放器画面与声音的 PC 提供。
    pub const STREAM: &str = "media.stream";
    /// 读取所提供文件的流服务与操作。
    pub const SERVICE: &str = "media";
    pub const OP_FILE: &str = "file";
    pub const VERSION: u32 = 1;
    /// 一次 `media.file` 读取最多返回的字节数。
    pub const MAX_READ: u64 = 4 * 1024 * 1024;
}

/// PC 播放器播放的视频文件，随 `media.watch` 提供给手机
/// 自行播放（`docs/dev/protocol/media.md` §4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchFile {
    /// 文件名，供手机播放器判断格式。
    pub name: String,
    /// 大小（字节）。
    pub size: u64,
    /// PC 播放到的位置，毫秒。
    #[serde(default)]
    pub position: u64,
}

impl WatchFile {
    pub fn is_valid(&self) -> bool {
        (1..=media_limits::TEXT_CHARS).contains(&self.name.chars().count())
            && is_valid_file_name(&self.name)
            && self.size > 0
    }
}

/// `media/file` 流上 `media.file` 的消息体：从 `offset` 开始读取所提供
/// 文件的 `length` 字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFileRead {
    pub offset: u64,
    pub length: u64,
}

/// `media.file.meta` 的消息体：文件大小以及随后跟随多少字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFileMeta {
    pub size: u64,
    pub length: u64,
}

/// `media.watch` 的消息体：PC 提议把其播放器播放的内容
/// 流式发送给手机。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaWatch {
    /// PC 为该播放器分配的 ID，与 `media.state` 中一致。
    pub player: String,
    /// 它播放什么，用于与提议一起展示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 手机自行播放的视频文件，从 PC 读取，
    /// 而不是观看 PC 的流。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<WatchFile>,
}

impl MediaWatch {
    pub fn is_valid(&self) -> bool {
        (1..=media_limits::ID_BYTES).contains(&self.player.len())
            && self
                .title
                .as_ref()
                .is_none_or(|t| t.chars().count() <= media_limits::TEXT_CHARS)
            && self.file.as_ref().is_none_or(WatchFile::is_valid)
    }
}

// ---- 动作（docs/dev/protocol/actions.md） ----

/// `pc.power` 的消息体：`lock`、`sleep`、`hibernate`（仅发给声明
/// [`pc_power::HIBERNATE`] 的 PC）或 `shutdown`（仅发给声明
/// [`pc_power::SHUTDOWN`] 的 PC）或 `restart`（仅发给声明 [`pc_power::RESTART`] 的 PC）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcPower {
    pub action: String,
}

pub mod pc_power {
    /// 由当前可以休眠的 PC 提供（休眠可能被关掉，
    /// 或没有可保存的位置）。
    pub const HIBERNATE: &str = "pc.power.hibernate";
    /// 由允许手机休眠的 PC 提供（D372）。
    pub const SHUTDOWN: &str = "pc.power.shutdown";
    /// 由允许手机重启的 PC 提供。
    pub const RESTART: &str = "pc.power.restart";
}

/// 发送的最长链接长度（字节）。
pub const LINK_MAX_BYTES: usize = 4096;

/// Wake-on-LAN 的常量与限制（`docs/dev/protocol/actions.md` §2.3）。
pub mod wake {
    /// 由共享网卡地址的 PC 提供（`pc.wake_info`）。
    pub const CAP: &str = "pc.wake";
    /// 一条 `pc.wake_info` 消息中硬件地址的最大数量。
    pub const MAX_ADAPTERS: usize = 8;
    /// 一条 `pc.wake_info` 消息中定向子网广播地址的最大数量。
    pub const MAX_BROADCASTS: usize = 16;
    /// 标准 Wake-on-LAN 魔术包的大小（`6 + 16 * 6`）。
    pub const MAGIC_PACKET_BYTES: usize = 102;
    /// Wake-on-LAN 魔术包的标准 UDP 端口。
    pub const DEFAULT_PORTS: &[u16] = &[9, 7];
}

/// 解析写成 `"aa:bb:cc:dd:ee:ff"` 或 `"AA-BB-CC-DD-EE-FF"` 的
/// 6 字节硬件（MAC）地址。拒绝全零（`00:00:00:00:00:00`）和
/// 广播（`ff:ff:ff:ff:ff:ff`）地址。
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let s = s.trim();
    let sep = if s.contains(':') { ':' } else { '-' };
    let mut bytes = [0u8; 6];
    let mut parts = s.split(sep);
    for slot in &mut bytes {
        let part = parts.next()?;
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *slot = u8::from_str_radix(part, 16).ok()?;
    }
    // 组播地址（首字节最低位为 1）不会属于任何网卡。
    if parts.next().is_some() || bytes == [0; 6] || bytes[0] & 1 == 1 {
        return None;
    }
    Some(bytes)
}

/// 把 6 字节硬件（MAC）地址格式化为小写 `"aa:bb:cc:dd:ee:ff"`。
pub fn format_mac(mac: &[u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// 构造标准的 102 字节 Wake-on-LAN 魔术包：6 字节 `0xFF`，
/// 后跟重复 16 次的 `mac`。
pub fn magic_packet(mac: &[u8; 6]) -> [u8; wake::MAGIC_PACKET_BYTES] {
    let mut pkt = [0xffu8; wake::MAGIC_PACKET_BYTES];
    for i in 0..16 {
        let start = 6 + i * 6;
        pkt[start..start + 6].copy_from_slice(mac);
    }
    pkt
}

/// 由网卡的 IPv4 地址与链路上前缀长度（`1..=30`）计算定向 IPv4 子网
/// 广播地址（`ip | !mask`）。拒绝未指定、回环、
/// 链路本地（`169.254.0.0/16`）、组播和
/// 广播地址。
pub fn ipv4_broadcast(ip: std::net::Ipv4Addr, prefix_len: u8) -> Option<std::net::Ipv4Addr> {
    if !(1..=30).contains(&prefix_len)
        || ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
    {
        return None;
    }
    let mask = u32::MAX << (32 - u32::from(prefix_len));
    let bcast = std::net::Ipv4Addr::from(u32::from(ip) | !mask);
    (!bcast.is_unspecified() && !bcast.is_loopback() && !bcast.is_multicast()).then_some(bcast)
}

fn parse_wake_broadcast(s: &str) -> Option<std::net::Ipv4Addr> {
    let ip: std::net::Ipv4Addr = s.trim().parse().ok()?;
    if ip.is_unspecified() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() {
        return None;
    }
    Some(ip)
}

/// `pc.wake_info` 的消息体（`docs/dev/protocol/actions.md` §2.3）：PC 的
/// 支持唤醒的网卡 MAC 地址与定向子网广播地址。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcWakeInfo {
    /// 硬件地址（`"aa:bb:cc:dd:ee:ff"`），首选网卡在前。
    /// 用户为此手机关闭 `pc_actions` 时为空。
    #[serde(default)]
    pub macs: Vec<String>,
    /// 定向 IPv4 子网广播地址（如 `"192.168.1.255"`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub broadcasts: Vec<String>,
}

/// 绝不把硬件地址或 IP 地址打印到日志（协议 v0 §11）。
impl std::fmt::Debug for PcWakeInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PcWakeInfo")
            .field("macs", &self.macs.len())
            .field("broadcasts", &self.broadcasts.len())
            .finish()
    }
}

impl PcWakeInfo {
    pub fn is_valid(&self) -> bool {
        self.macs.len() <= wake::MAX_ADAPTERS
            && self.broadcasts.len() <= wake::MAX_BROADCASTS
            && self.macs.iter().all(|m| parse_mac(m).is_some())
            && self
                .broadcasts
                .iter()
                .all(|b| parse_wake_broadcast(b).is_some())
    }

    /// 把 MAC 地址规范化为小写 `"aa:bb:cc:dd:ee:ff"`，过滤掉
    /// 无效条目，保持顺序去重，并强制执行协议
    /// 边界。
    pub fn sanitized(self) -> Self {
        let mut macs = Vec::new();
        for m in self.macs {
            if let Some(bytes) = parse_mac(&m) {
                let norm = format_mac(&bytes);
                if !macs.contains(&norm) {
                    macs.push(norm);
                    if macs.len() >= wake::MAX_ADAPTERS {
                        break;
                    }
                }
            }
        }
        if macs.is_empty() {
            return Self::default();
        }
        let mut broadcasts = Vec::new();
        for b in self.broadcasts {
            if let Some(ip) = parse_wake_broadcast(&b) {
                let norm = ip.to_string();
                if !broadcasts.contains(&norm) {
                    broadcasts.push(norm);
                    if broadcasts.len() >= wake::MAX_BROADCASTS {
                        break;
                    }
                }
            }
        }
        Self { macs, broadcasts }
    }

    /// 编码为 `"mac1,mac2|bcast1,bcast2"`，供 `peers.wake_info` 列使用。
    pub fn to_storage_string(&self) -> String {
        let clean = self.clone().sanitized();
        if clean.macs.is_empty() {
            String::new()
        } else {
            format!("{}|{}", clean.macs.join(","), clean.broadcasts.join(","))
        }
    }

    /// 从 `peers.wake_info` 列解码（为空或无效时返回 `None`）。
    pub fn from_storage_str(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let (macs_part, bcasts_part) = s.split_once('|').unwrap_or((s, ""));
        let info = Self {
            macs: macs_part
                .split(',')
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect(),
            broadcasts: bcasts_part
                .split(',')
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect(),
        }
        .sanitized();
        (!info.macs.is_empty()).then_some(info)
    }
}

/// 中继的 Wake-on-LAN 请求（`wake.relay`）：发给目标局域网中
/// 在线的已配对对端，请它为 `mac` 广播一个 UDP 魔术包。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeRelay {
    pub mac: [u8; 6],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broadcast: Option<String>,
}

/// 从 PC 流式发送到手机的低延迟 PCM 音频帧（`audio.pcm`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioPcmFrame {
    pub sample_rate: u32,
    pub channels: u8,
    #[serde(with = "serde_bytes")]
    pub pcm: Vec<u8>,
}

// ---- 屏幕镜像（docs/dev/protocol/mirror.md） ----

pub mod mirror {
    /// 由共享其屏幕的手机提供（需用户同意）。
    pub const CAPTURE: &str = "mirror.capture";
    /// 由展示手机屏幕的 PC 提供。
    pub const VIEW: &str = "mirror.view";
    pub const SERVICE: &str = "mirror";
    pub const OP_VIDEO: &str = "video";
    pub const VERSION: u32 = 1;
    /// 流重置码：镜像已停止。
    pub const STOPPED: u32 = 11;
    /// 由镜像时接收 PC 输入的手机提供。
    pub const INPUT: &str = "mirror.input";
    /// 单条消息中键入的文本，至多这么多字节。
    pub const MAX_TEXT_BYTES: usize = 4096;
    pub const H264: &str = "h264";
    pub const H265: &str = "h265";
    pub const AV1: &str = "av1";
    /// 由能解码 HEVC 视频流的设备提供。
    pub const HEVC: &str = "mirror.decode.hevc";
    /// 由镜像时流式发送全部声音的手机提供。
    pub const AUDIO: &str = "mirror.audio";
    /// 由流式发送允许出声的应用声音的手机提供。
    pub const AUDIO_PLAYBACK: &str = "mirror.audio.playback";
    /// 由播放镜像手机声音的 PC 提供。
    pub const LISTEN: &str = "mirror.listen";
    /// 由可被手机请求播放其声音的 PC 提供（`mirror.listen.ask`，#398）。
    pub const LISTEN_ASK: &str = "mirror.listen.ask";
    /// 由逐包上报到达情况、并利用这些报告避免发送超前于
    /// 链路的设备提供。
    pub const PACE: &str = "mirror.pace";
    /// 由独立分享其声音（不带画面）的手机提供
    /// （`MirrorStart::sound_only`）。
    pub const SOUND: &str = "mirror.sound";
    /// 由把手机声音以自身音量保留在 PC 上、并双向共享的设备提供
    /// （`mirror.volume`，#577）：包括 PC 上的滑块，
    /// 以及在手机声音于 PC 上播放时使用手机音量键。
    pub const VOLUME: &str = "mirror.volume";
    pub const OP_AUDIO: &str = "audio";
    /// 16 位小端 PCM，声道交错。
    pub const PCM: &str = "pcm_s16le";
    /// 由在独立显示器上运行应用、并在独立窗口中显示它
    /// （Elevated）的手机提供。
    pub const VIRTUAL_DISPLAY: &str = "mirror.virtual_display";
    /// 由能区分次级 Android 应用配置（`mirror.apps` 上的 `user_id` 和
    /// `profile_kind`，`mirror.start` 上的 `app_user`）的两端设备提供。
    pub const APP_PROFILES: &str = "mirror.app_profiles";
    /// Android 工作配置（`PhoneApp` 上的 `profile_kind`）。
    pub const PROFILE_WORK: &str = "work";
    /// 克隆或 OEM 双开配置（`PhoneApp` 上的 `profile_kind`）。
    pub const PROFILE_CLONE: &str = "clone";

    /// `kind` 是否为已知的次级应用配置类型。
    pub fn is_profile_kind(kind: &str) -> bool {
        matches!(kind, PROFILE_WORK | PROFILE_CLONE)
    }
    /// 由按 PC 要求卸载应用的手机提供（Elevated，D349）。
    pub const APP_UNINSTALL: &str = "mirror.apps.uninstall";
    /// 与 [`APP_UNINSTALL`] 一起声明，表示手机会先在 Android 自己的
    /// 对话框里询问用户（Google Play 版本）：PC 提示在手机上确认，
    /// 回答可能要等用户操作之后才来。
    pub const APP_UNINSTALL_ASKS: &str = "mirror.apps.uninstall.ask";
    /// 由替 PC 管理应用的手机提供（Elevated，
    /// #762）：`mirror.apps.manage`，以及 PC 请求时
    /// `mirror.apps` 中的已停用应用（`AppsQuery::off`）。
    pub const APP_MANAGE: &str = "mirror.apps.manage";
    /// 由能同时按住 PC 多个手指的手机提供
    /// （`mirror.input` 触摸上的 `pointer`，#739）：仅在启用
    /// Elevated 外壳辅助程序时可用，它把这些注入为一次多点触控手势。
    pub const TOUCH_MULTI: &str = "mirror.touch.multi";
    /// `mirror.input` 触摸可以指定的最大手指编号（共十个）。
    pub const MAX_POINTER: u8 = 9;
    /// 手机自身屏幕的会话；应用窗口使用其它值。
    pub const SCREEN: u32 = 0;
    /// 一条 `mirror.apps` 应答中的应用数上限。
    pub const MAX_APPS: usize = 500;
    /// 一个应用的图标（PNG）大小上限。
    pub const MAX_ICON_BYTES: usize = 8 * 1024;
    /// 由把 PC 鼠标移过屏幕边缘、并用自己指针的手机提供
    /// （`pointer.*`，docs/dev/protocol/mirror.md）。
    pub const POINTER: &str = "mirror.pointer";
    /// `mirror.notice`：手机拒绝 PC 的点击和按键（在小米上，
    /// 直到打开 USB 调试（安全设置）为止）。
    pub const NOTICE_INPUT_BLOCKED: &str = "input_blocked";
    /// `mirror.notice`：PC 无法开始或继续共享它的屏幕。
    pub const NOTICE_PC_CAPTURE_FAILED: &str = "pc_capture_failed";
    /// 由列出屏幕（`mirror.displays`）并共享手机所选的
    /// 那一个（`MirrorStart::display`）的 PC 提供。
    pub const DISPLAYS: &str = "mirror.displays";
    /// 由把声音随屏幕一起发送给请求它的手机（对 PC 屏幕的视图，
    /// `MirrorStart::audio`）的 PC 提供，
    /// 与 Play on phone 和 Phone speaker 的发送方式相同。
    pub const CAPTURE_SOUND: &str = "mirror.capture.sound";
    /// 一条 `mirror.displays` 应答中的屏幕数上限。
    pub const MAX_DISPLAYS: usize = 16;
    /// 次级 Android 用户配置 ID 的最大值（`user_id` / `app_user`）。
    pub const MAX_APP_USER: u32 = 100_000;
    pub const WINDOWS: &str = "mirror.windows";
    pub const MAX_WINDOWS: usize = 64;
    pub const MAX_PREVIEW_BYTES: usize = 48 * 1024;
}

/// 手机以能力形式声明自己运行的系统
/// （docs/dev/protocol/capabilities.md）。旧版对端会忽略它们。
pub mod platform {
    /// 由运行华为 HarmonyOS 的手机提供（#541）：
    /// 基于 Android 的版本（4 及更早）以及
    /// HarmonyOS 5 及之后的 Android 应用层。
    pub const HARMONY: &str = "os.harmony";
    /// 由系统不允许 SgLink 的辅助功能服务（Assist）运行的
    /// 手机提供，因此 `mirror.input` 无法来自 Assist：
    /// HarmonyOS 5 及之后（#541）。
    pub const ASSIST_BLOCKED: &str = "input.assist_blocked";
}

/// PC 可以要求手机对其应用执行什么操作（`mirror.apps.manage`，
/// #762），以及手机拒绝的理由。
pub mod app_manage {
    /// 在手机上打开该应用的“应用信息”界面。
    pub const INFO: &str = "info";
    /// 停止应用，如同应用信息里的“强制停止”。
    pub const FORCE_STOP: &str = "force_stop";
    /// 清除手机上该应用的全部数据，如同“清除存储”。
    pub const CLEAR_DATA: &str = "clear_data";
    /// 停用该应用（Android 的“停用”）：它仍留在手机上，但
    /// 不会运行，也不会显示。
    pub const OFF: &str = "off";
    /// 重新启用已停用的应用。
    pub const ON: &str = "on";
    /// 本版本知道的全部动作。手机对其它动作回答 `UNSUPPORTED`。
    pub const ACTIONS: [&str; 5] = [INFO, FORCE_STOP, CLEAR_DATA, OFF, ON];

    /// 错误码：该手机的“从此 PC 管理应用”开关对此 PC
    /// 是关闭的（除 [`INFO`] 和 [`FORCE_STOP`] 外，每个动作都需要它）。
    pub const SWITCH_OFF: &str = "APP_MANAGE_OFF";
    /// 错误码：手机绝不对此应用执行该操作（SgLink、
    /// 主屏幕、键盘，以及 Android 自身的一部分）。
    pub const PROTECTED: &str = "APP_PROTECTED";

    /// 本版本是否知道 `action`。
    pub fn is_action(action: &str) -> bool {
        ACTIONS.contains(&action)
    }

    /// `action` 是否需要手机的“从此 PC 管理应用”开关：
    /// 除打开应用信息和停止应用之外都需要，后者不会造成损失。
    pub fn needs_switch(action: &str) -> bool {
        !matches!(action, INFO | FORCE_STOP)
    }
}

/// `name` 是否像 Android 包名。
pub fn is_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.split('.').count() >= 2
        && name.split('.').all(|part| {
            part.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// PC 上手机应用的规范标识：主用户（`0`）用 `"pkg"`，
/// 克隆/次级 Android 配置（`1..=mirror::MAX_APP_USER`）用
/// `"pkg.<user_id>"`。与 [`is_package_name`] 不相交，因为 Java
/// 包名段不能以数字开头。
pub fn app_key(pkg: &str, user_id: Option<u32>) -> String {
    match user_id.filter(|&u| (1..=mirror::MAX_APP_USER).contains(&u)) {
        Some(u) => format!("{pkg}.{u}"),
        None => pkg.to_owned(),
    }
}

/// 把应用 key（`"pkg"` 或 `"pkg.<user_id>"`）拆成 `(pkg, user_id)`。
pub fn parse_app_key(key: &str) -> Option<(&str, Option<u32>)> {
    if is_package_name(key) {
        return Some((key, None));
    }
    let (pkg, uid_str) = key.rsplit_once('.')?;
    if !is_package_name(pkg)
        || uid_str.is_empty()
        || uid_str.starts_with('0')
        || !uid_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let uid: u32 = uid_str.parse().ok()?;
    (1..=mirror::MAX_APP_USER)
        .contains(&uid)
        .then_some((pkg, Some(uid)))
}

/// `key` 是否是有效的手机应用 key（`"pkg"` 或 `"pkg.<user_id>"`）。
pub fn is_app_key(key: &str) -> bool {
    parse_app_key(key).is_some()
}

/// `mirror.start` 的消息体：把你的屏幕给我看。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorStart {
    /// 较长边的最大像素数（手机会等比缩小）。
    pub max_size: u32,
    /// 每秒帧数上限。
    pub fps: u32,
    /// 目标比特率（每秒比特）。
    pub bitrate: u32,
    /// 也可以流式发送手机声音（当它能时）。从查看 PC 屏幕的手机发出时：
    /// 也发送 PC 的声音，且只发给声明了
    /// [`mirror::CAPTURE_SOUND`] 的 PC。
    #[serde(default)]
    pub audio: bool,
    /// PC 为本次镜像分配的编号：手机屏幕为 [`mirror::SCREEN`]，
    /// 应用窗口为其它值。
    #[serde(default)]
    pub session: u32,
    /// 要在独立显示器上运行并显示的应用（包名），
    /// 而不是手机屏幕（会话不为 SCREEN）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// 镜像手机屏幕期间保持手机不休眠（`session == SCREEN`）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stay_awake: bool,
    /// 镜像期间关闭手机物理屏幕（`session == SCREEN`，Elevated）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub screen_off: bool,
    /// Play on phone：展示该 PC 播放器（其 ID，与 `media.state` 中一致）
    /// 正在播放的内容，而不是 PC 屏幕（`session == SCREEN`，发给
    /// 用 `media.watch` 声明了该项的 PC）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
    /// 只要手机声音，不要画面（`session == SCREEN`，发给声明了
    /// [`mirror::SOUND`] 的手机）。PC 无窗口地播放它。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sound_only: bool,
    /// 要共享哪块 PC 屏幕（取自 `mirror.displays` 的 id），发给声明了
    /// [`mirror::DISPLAYS`] 的 PC；为 `None` 时用它的主屏幕。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<u32>,
    /// 运行 [`MirrorStart::app`] 的次级 Android 用户配置
    /// （克隆/双开/工作配置为 `1..=mirror::MAX_APP_USER`；为 `None` 时
    /// 是主用户 `0`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_user: Option<u32>,
    /// 来自 `mirror.windows` 的不透明 PC 窗口 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    /// 与 [`MirrorStart::sound_only`] 配合：声音只是锦上添花（PC 的
    /// 应用窗口没有它也能工作），因此无法在不询问的情况下共享声音
    /// （Android 的屏幕捕获提示）的手机会干脆不要声音
    /// （#1061）。此版本之前的手机忽略该字段，仍可能询问。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_prompt: bool,
}

impl MirrorStart {
    /// 要么没有应用（纯屏幕），要么带独立会话的应用。
    pub fn is_valid(&self) -> bool {
        if let Some(window) = &self.window {
            return valid_mirror_window_id(window)
                && self.session == mirror::SCREEN
                && self.app.is_none()
                && self.app_user.is_none()
                && self.watch.is_none()
                && self.display.is_none()
                && !self.audio
                && !self.sound_only
                && !self.stay_awake
                && !self.screen_off;
        }
        if self.sound_only {
            // 手机自身的声音：没有应用、没有播放器，也与屏幕无关。
            return self.session == mirror::SCREEN
                && self.audio
                && self.app.is_none()
                && self.app_user.is_none()
                && self.watch.is_none()
                && !self.stay_awake
                && !self.screen_off;
        }
        let watch_ok = self
            .watch
            .as_ref()
            .is_none_or(|p| self.app.is_none() && (1..=media_limits::ID_BYTES).contains(&p.len()));
        watch_ok
            && match &self.app {
                None => self.session == mirror::SCREEN && self.app_user.is_none(),
                Some(app) => {
                    self.session != mirror::SCREEN
                        && is_package_name(app)
                        && self
                            .app_user
                            .is_none_or(|u| (1..=mirror::MAX_APP_USER).contains(&u))
                        && !self.stay_awake
                        && !self.screen_off
                }
            }
    }
}

/// `mirror.power` 的消息体：在镜像手机屏幕（`session == SCREEN`）
/// 期间修改 `stay_awake` 或 `screen_off`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorPower {
    #[serde(default)]
    pub stay_awake: bool,
    #[serde(default)]
    pub screen_off: bool,
}

/// `mirror.rotate` 的消息体：把被镜像的手机屏幕（`session ==`
/// `SCREEN`）旋到横屏或转回竖屏（#473）。手机在镜像期间
/// 会保持这个方向，然后恢复自己的旋转。此前版本的手机
/// 会忽略它。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorRotate {
    #[serde(default)]
    pub landscape: bool,
}

/// `mirror.sound` 的消息体：镜像手机屏幕期间，把手机声音送往 PC，
/// 还是留在手机上。此前版本的手机忽略它。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorSound {
    pub on: bool,
}

/// `mirror.volume` 的消息体：手机声音在 PC 上播放的音量，
/// `0..=100`，两端都可设置（PC 的滑块、手机的音量键）。
/// 不应答。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorVolume {
    pub level: u8,
}

impl MirrorVolume {
    pub fn is_valid(&self) -> bool {
        self.level <= 100
    }
}

/// `mirror.stop`、`mirror.keyframe` 或 `mirror.input` 针对的是哪一路镜像
/// （其消息体，或消息体的一部分；缺省表示屏幕）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorSession {
    #[serde(default)]
    pub session: u32,
}

/// `mirror.stop` 的消息体：哪一路镜像，以及（来自手机）当结束原因
/// 值得告知观看者时说明原因（某个应用窗口的应用
/// 无法启动）。旧设备忽略 `reason`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorStop {
    #[serde(default)]
    pub session: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl MirrorStop {
    /// `reason` 的最大字节数。
    pub const MAX_REASON: usize = 300;

    pub fn is_valid(&self) -> bool {
        self.reason
            .as_ref()
            .is_none_or(|r| r.len() <= Self::MAX_REASON)
    }
}

/// `mirror.notice` 的消息体：观看者应告知其用户的
/// 关于某路镜像的消息，用约定的码表示（`mirror::NOTICE_*`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorNotice {
    #[serde(default)]
    pub session: u32,
    pub code: String,
}

impl MirrorNotice {
    pub fn is_valid(&self) -> bool {
        (1..=32).contains(&self.code.len())
            && self
                .code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'_')
    }
}

/// PC 的一块屏幕（`mirror.displays`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorDisplay {
    /// `MirrorStart::display` 用它来命名；在 PC 屏幕不变期间保持稳定。
    pub id: u32,
    /// 像素尺寸。
    pub width: u32,
    pub height: u32,
    /// PC 的主屏幕。
    #[serde(default)]
    pub primary: bool,
    /// 请求方要求预览时附带的小尺寸监视器快照。
    #[serde(default, with = "serde_bytes", skip_serializing_if = "Vec::is_empty")]
    pub preview: Vec<u8>,
}

/// 对 `mirror.displays` 的应答（空消息体表示请求）：PC 的屏幕，
/// 主屏幕在前。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorDisplays {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub want_previews: bool,
    #[serde(default)]
    pub displays: Vec<MirrorDisplay>,
}

impl MirrorDisplays {
    pub fn is_valid(&self) -> bool {
        self.displays.len() <= mirror::MAX_DISPLAYS
            && self.displays.iter().all(|d| {
                d.width > 0
                    && d.height > 0
                    && d.width <= 65_536
                    && d.height <= 65_536
                    && d.preview.len() <= mirror::MAX_PREVIEW_BYTES
            })
    }
}

/// 已配对 PC 上可选择的一个窗口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorWindow {
    pub id: String,
    pub title: String,
    #[serde(default, with = "serde_bytes", skip_serializing_if = "Vec::is_empty")]
    pub preview: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorWindows {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub want_previews: bool,
    #[serde(default)]
    pub windows: Vec<MirrorWindow>,
}

fn valid_mirror_window_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b':')
}

impl MirrorWindows {
    pub fn is_valid(&self) -> bool {
        self.windows.len() <= mirror::MAX_WINDOWS
            && self.windows.iter().all(|w| {
                valid_mirror_window_id(&w.id)
                    && (1..=1024).contains(&w.title.len())
                    && w.preview.len() <= mirror::MAX_PREVIEW_BYTES
            })
    }
}

/// `mirror.resize` 的消息体：调整应用窗口显示器的大小（`session != 0`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorResize {
    pub session: u32,
    pub width: u32,
    pub height: u32,
    /// 应用绘制的尺寸，为显示器常规密度的百分比
    /// （不提供时为 100；此前版本的手机忽略它）。
    #[serde(default = "MirrorResize::usual_zoom")]
    pub zoom: u32,
}

impl MirrorResize {
    pub const ZOOM: std::ops::RangeInclusive<u32> = 50..=200;

    fn usual_zoom() -> u32 {
        100
    }

    pub fn is_valid(&self) -> bool {
        self.session != mirror::SCREEN
            && (64..=4096).contains(&self.width)
            && (64..=4096).contains(&self.height)
            && Self::ZOOM.contains(&self.zoom)
    }
}

/// 可在窗口中打开的 PC 应用（位于 `mirror.apps` 应答中）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneApp {
    /// 包名。
    pub pkg: String,
    pub label: String,
    /// 小图标（PNG），至多 [`mirror::MAX_ICON_BYTES`]。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub icon: Option<Vec<u8>>,
    /// 拥有此应用的 Android 用户配置（主用户 `0` 为 `None`；
    /// 克隆/双开/工作配置为 `1..=mirror::MAX_APP_USER` 的 `Some(u)`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<u32>,
    /// 拥有此应用的次级 Android 配置类型（`"work"` 或 `"clone"`），
    /// 主用户应用为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_kind: Option<String>,
    /// 在手机上已停用：它无法打开，只能被重新启用。仅出现在
    /// 向请求方（`AppsQuery::off`，#762）提供的应答中。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

impl std::fmt::Debug for PhoneApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhoneApp")
            .field("pkg", &self.pkg)
            .field("user_id", &self.user_id)
            .field("profile_kind", &self.profile_kind)
            .field("off", &self.off)
            .field("icon", &self.icon.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

/// `mirror.apps.uninstall` 的消息体：要从手机上移除的应用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUninstall {
    pub pkg: String,
}

impl AppUninstall {
    pub fn is_valid(&self) -> bool {
        is_package_name(&self.pkg)
    }
}

/// `mirror.apps.manage` 的消息体：对手机某个应用（主用户）
/// 执行一个动作（[`app_manage::ACTIONS`] 之一）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppManage {
    pub pkg: String,
    pub action: String,
}

impl AppManage {
    /// 真实的包名。本版本不认识的动作仍是合法消息：
    /// 手机回答 `UNSUPPORTED`，这样较新的 PC 也能
    /// 向较旧的手机发起请求。
    pub fn is_valid(&self) -> bool {
        is_package_name(&self.pkg)
            && !self.action.is_empty()
            && self.action.len() <= 32
            && self
                .action
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'_')
    }
}

/// `mirror.apps` 请求的消息体。0.1.7 之前的 PC 不发它，按全部
/// 使用默认值处理；此前版本的手机忽略它。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AppsQuery {
    /// 同时列出手机上已停用的应用（`PhoneApp::off`），供
    /// 能重新启用它们的 PC 使用。只有声明了
    /// [`mirror::APP_MANAGE`] 的手机才会这样做。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

/// `mirror.apps` 应答的消息体：手机的应用，按名称排序。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PhoneApps {
    pub apps: Vec<PhoneApp>,
}

/// `mirror.input` 的消息体：PC 在镜像屏幕上的鼠标、键盘和手柄。
/// 位置是屏幕的分数（0 在左或上，1
/// 在右或下），因此在任何尺寸下都成立。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum MirrorInput {
    /// 一根手指：按下、移动、抬起（手机会把它们变成点击、长按
    /// 和滑动）。`pointer` 表示是哪根手指，用于多指同时操作
    /// （#739）：除非手机声明了
    /// [`mirror::TOUCH_MULTI`]，否则默认是 0。此前版本的手机把每次触摸都当作手指 0。
    Touch {
        action: TouchAction,
        x: f32,
        y: f32,
        #[serde(default, skip_serializing_if = "is_first_finger")]
        pointer: u8,
    },
    /// 某点处的鼠标滚轮，单位是格（正数：向下/向右）。
    Scroll { x: f32, y: f32, dx: f32, dy: f32 },
    /// 没有文本的按键：取自 [`mirror_keys`]。
    Key { key: String },
    /// 键入的文本，输入到当前焦点处。
    Text { text: String },
    /// 手柄控制器状态（XInput 风格按键位掩码、摇杆轴和扳机）。
    Gamepad {
        buttons: u16,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u8,
        rt: u8,
    },
}

fn is_first_finger(pointer: &u8) -> bool {
    *pointer == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TouchAction {
    Down,
    Move,
    Up,
}

/// `mirror.input` 可以发送的按键。
pub mod mirror_keys {
    pub const BACK: &str = "back";
    pub const HOME: &str = "home";
    pub const RECENTS: &str = "recents";
    pub const ENTER: &str = "enter";
    pub const BACKSPACE: &str = "backspace";
    pub const DELETE: &str = "delete";
    pub const LEFT: &str = "left";
    pub const RIGHT: &str = "right";
    pub const UP: &str = "up";
    pub const DOWN: &str = "down";
    pub const TAB: &str = "tab";
    pub const NOTIFICATIONS: &str = "notifications";
    pub const KEYBOARD_ON: &str = "keyboard_on";
    pub const KEYBOARD_OFF: &str = "keyboard_off";
    /// 在焦点文本框中复制、剪切和全选（PC 的 Ctrl+C、
    /// Ctrl+X 和 Ctrl+A）。此前版本的手机丢弃这些。
    pub const COPY: &str = "copy";
    pub const CUT: &str = "cut";
    pub const SELECT_ALL: &str = "select_all";
    /// 锁定手机。此前版本的手机丢弃它。
    pub const LOCK: &str = "lock";
    /// 按下焦点聊天框的“发送”（PC 的 Enter，需开启 "Enter 发送
    /// 消息"）。此前版本的手机丢弃它。
    pub const SEND: &str = "send";
    pub const ALL: &[&str] = &[
        BACK,
        HOME,
        RECENTS,
        ENTER,
        BACKSPACE,
        DELETE,
        LEFT,
        RIGHT,
        UP,
        DOWN,
        TAB,
        NOTIFICATIONS,
        KEYBOARD_ON,
        KEYBOARD_OFF,
        COPY,
        CUT,
        SELECT_ALL,
        LOCK,
        SEND,
    ];
}

/// `mirror.input`：输入的字段，以及不属于屏幕时的会话
/// （早于会话机制的手机忽略它）。
pub fn mirror_input_envelope(
    input: &MirrorInput,
    session: u32,
) -> Result<crate::Envelope, crate::ProtocolError> {
    let mut env = crate::Envelope::new(types::MIRROR_INPUT, input)?;
    if session != mirror::SCREEN {
        env.push_map_entry("session", session);
    }
    Ok(env)
}

/// 绝不打印键入的文本（协议 v0 §11）。
impl std::fmt::Debug for MirrorInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MirrorInput::Touch {
                action, pointer: 0, ..
            } => write!(f, "Touch({action:?})"),
            MirrorInput::Touch {
                action, pointer, ..
            } => write!(f, "Touch({action:?}, {pointer})"),
            MirrorInput::Scroll { .. } => f.write_str("Scroll"),
            MirrorInput::Key { key } => write!(f, "Key({key})"),
            MirrorInput::Text { text } => write!(f, "Text({} bytes)", text.len()),
            MirrorInput::Gamepad { buttons, .. } => write!(f, "Gamepad({buttons:#06x})"),
        }
    }
}

impl MirrorInput {
    pub fn is_valid(&self) -> bool {
        let on_screen = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        match self {
            MirrorInput::Touch { x, y, pointer, .. } => {
                on_screen(*x) && on_screen(*y) && *pointer <= mirror::MAX_POINTER
            }
            MirrorInput::Scroll { x, y, dx, dy } => {
                on_screen(*x)
                    && on_screen(*y)
                    && dx.is_finite()
                    && dy.is_finite()
                    && dx.abs() <= 100.0
                    && dy.abs() <= 100.0
            }
            MirrorInput::Key { key } => mirror_keys::ALL.contains(&key.as_str()),
            MirrorInput::Text { text } => !text.is_empty() && text.len() <= mirror::MAX_TEXT_BYTES,
            MirrorInput::Gamepad { .. } => true,
        }
    }
}

// ---- PC 鼠标在手机上（`pointer.*`） ----

/// PC 的鼠标从手机屏幕的哪条边进入，或
/// 离开哪条边：朝向 PC 的那条边。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerEdge {
    Left,
    Right,
}

/// `pointer.enter` 的消息体（PC → 手机，请求）：PC 的鼠标越过
/// 自己屏幕的边缘朝手机移动，`y` 为沿纵向下移的比例（0 到 1）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointerEnter {
    pub edge: PointerEdge,
    pub y: f32,
}

impl PointerEnter {
    pub fn is_valid(&self) -> bool {
        self.y.is_finite() && (0.0..=1.0).contains(&self.y)
    }
}

/// 对 `pointer.enter`（以及 `pointer.where` 的尺寸查询）的应答：
/// 手机指针所见的屏幕，单位为像素，以及
/// `pointer.move` 每次计数移动多远。PC 据此跟随指针，只在
/// 它要离开的那条边附近才查询 `pointer.where`。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointerScreen {
    pub width: u32,
    pub height: u32,
    /// 每次计数的像素数。
    pub scale: f32,
}

impl PointerScreen {
    pub fn is_valid(&self) -> bool {
        (1..=16_384).contains(&self.width)
            && (1..=16_384).contains(&self.height)
            && self.scale.is_finite()
            && (0.05..=64.0).contains(&self.scale)
    }
}

/// `pointer.move` 的消息体（PC → 手机）：鼠标移动了 `dx`、`dy` 计数，
/// 同时按住了 `buttons`（位：1 左，2 右，4 中），滚轮转了
/// `wheel` 格（正数：向上，与鼠标上报一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerMove {
    pub dx: i32,
    pub dy: i32,
    #[serde(default)]
    pub buttons: u8,
    #[serde(default)]
    pub wheel: i8,
}

impl PointerMove {
    /// 单次移动的计数上限（两次发送之间的一次快速滑动）。
    pub const MAX_COUNTS: i32 = 4096;

    pub fn is_valid(&self) -> bool {
        // `unsigned_abs`：`i32::MIN.abs()` 会溢出（release 下回绕为自身）。
        self.dx.unsigned_abs() <= Self::MAX_COUNTS.unsigned_abs()
            && self.dy.unsigned_abs() <= Self::MAX_COUNTS.unsigned_abs()
            && self.buttons <= 7
    }
}

/// 对 `pointer.where` 的应答（PC → 手机，请求）：手机的
/// 指针在哪里，单位为 [`PointerScreen`] 的像素。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointerAt {
    pub x: f32,
    pub y: f32,
}

impl PointerAt {
    pub fn is_valid(&self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.x >= 0.0 && self.y >= 0.0
    }
}

/// 镜像流的格式（配置包的数据，CBOR 编码）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorConfig {
    /// `h264`、`h265` 或 `av1`。
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// 这是哪一路镜像流（见 [`MirrorStart::session`]）。
    #[serde(default)]
    pub session: u32,
    /// PC 共享其屏幕时：本流显示的是它的哪块屏幕
    /// （`MirrorDisplay::id`），这样滑过多个屏幕的手机能区分
    /// 各流之间的帧。旧版 PC 不发送它；旧版手机
    /// 忽略它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<u32>,
}

impl MirrorConfig {
    pub fn to_cbor(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = ciborium::into_writer(self, &mut out);
        out
    }

    pub fn from_cbor(bytes: &[u8]) -> Result<MirrorConfig, crate::ProtocolError> {
        ciborium::from_reader(bytes).map_err(|e| crate::ProtocolError::BadMessage(e.to_string()))
    }

    /// 本版本可展示的格式：H.264、H.265 或 AV1，单边 1-8192 像素。
    pub fn is_valid(&self) -> bool {
        matches!(
            self.codec.as_str(),
            mirror::H264 | mirror::H265 | mirror::AV1
        ) && (1..=8192).contains(&self.width)
            && (1..=8192).contains(&self.height)
    }
}

/// 被镜像手机的声音的格式（音频流的配置包，
/// CBOR 编码）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorAudioConfig {
    /// `pcm_s16le`。
    pub codec: String,
    /// 每秒采样数。
    pub rate: u32,
    pub channels: u8,
}

impl MirrorAudioConfig {
    pub fn to_cbor(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = ciborium::into_writer(self, &mut out);
        out
    }

    pub fn from_cbor(bytes: &[u8]) -> Result<MirrorAudioConfig, crate::ProtocolError> {
        ciborium::from_reader(bytes).map_err(|e| crate::ProtocolError::BadMessage(e.to_string()))
    }

    /// 本版本可播放的格式：PCM，8-96 kHz，单声道或立体声。
    pub fn is_valid(&self) -> bool {
        self.codec == mirror::PCM
            && (8_000..=96_000).contains(&self.rate)
            && (1..=2).contains(&self.channels)
    }

    /// 一个采样帧（每个声道一个采样）的字节数。
    pub fn frame_bytes(&self) -> usize {
        2 * usize::from(self.channels)
    }
}

// ---- 手机当摄像头（docs/dev/protocol/webcam.md） ----

/// 手机当麦克风（`docs/dev/protocol/mic.md`）。
/// 经 USB 的 Elevated（`docs/dev/protocol/elevated-usb.md`）：没有
/// 无线调试的手机请它所插的 PC 经 USB 调试
/// 启动它的 Elevated 辅助程序。
pub mod elevated {
    /// 由能启动 USB 连接手机的辅助程序的 PC 提供。
    pub const USB: &str = "elevated.usb";
    /// PC 只为此包运行任何东西。
    pub const PACKAGE: &str = "app.sglink";
    /// PC 启动的辅助程序类，用 `app_process` 运行。
    pub const HELPER_CLASS: &str = "app.sglink.android.elevated.InputServer";
    /// 一个请求最多可携带的授权数。
    pub const MAX_GRANTS: usize = 8;
}

/// `elevated.usb.start` 的消息体：用 `token` 从 `apk` 启动辅助程序，
/// 先执行 `grants`（每一项都是手机自身的，见 [`is_valid_grant`]）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElevatedUsbStart {
    pub apk: String,
    pub token: String,
    #[serde(default)]
    pub grants: Vec<String>,
}

impl ElevatedUsbStart {
    pub fn is_valid(&self) -> bool {
        is_valid_app_apk(&self.apk)
            && (32..=64).contains(&self.token.len())
            && self.token.bytes().all(|b| b.is_ascii_hexdigit())
            && self.grants.len() <= elevated::MAX_GRANTS
            && self.grants.iter().all(|g| is_valid_grant(g))
    }
}

/// `elevated.usb.ready` 的消息体：辅助程序在这个回环端口上监听。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElevatedUsbReady {
    pub port: u16,
}

/// PC 传给手机 shell 的路径或命令可使用的字符：
/// 不能有 shell 会理解成不止一个词的字符。
fn is_shell_word(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/=~+-:".contains(&b))
}

/// 应用自身安装的 APK：`/data/app/<package>-<random>/base.apk`，或
/// Android 11 起的 `/data/app/~~<random>/<package>-<random>/base.apk`。Android
/// 按包名给目录命名，而包名从不会含 `-`，因此
/// 目录名到第一个 `-` 为止就是包名。它必须是
/// SgLink 自己的包（[`is_own_package`]）：否则名字只是包含它的另一个应用
/// （`com.x.app.sglink.y`）的代码就会被当作 shell 执行。
/// 该路径会成为 `CLASSPATH`，而 `:` 会把它拆成多个条目，因此
/// 其中不能含冒号（Android 的目录名从不含）。
pub fn is_valid_app_apk(apk: &str) -> bool {
    if apk.len() > 512 || apk.contains("..") || apk.contains(':') || !is_shell_word(apk) {
        return false;
    }
    let Some(dirs) = apk
        .strip_prefix("/data/app/")
        .and_then(|p| p.strip_suffix("/base.apk"))
    else {
        return false;
    };
    let package_dir = match dirs.split('/').collect::<Vec<_>>().as_slice() {
        [dir] => *dir,
        [random, dir] if random.starts_with("~~") && random.len() > 2 => *dir,
        _ => return false,
    };
    package_dir
        .split_once('-')
        .is_some_and(|(package, random)| is_own_package(package) && !random.is_empty())
}

/// SgLink 的包名。PC 应用的 debug 构建还接受其本地
/// 测试构建（`app.sglink.dev`，并排安装构建的
/// `applicationIdSuffix`）；release 构建不接受其它包名。
pub fn is_own_package(p: &str) -> bool {
    p == elevated::PACKAGE
        || (cfg!(debug_assertions) && p.strip_prefix(elevated::PACKAGE) == Some(".dev"))
}

/// 手机可以为自己索取的授权，别的都不行：SgLink 自身包的
/// 权限或 app op，或它自己的通知监听器。
pub fn is_valid_grant(grant: &str) -> bool {
    let words: Vec<&str> = grant.split(' ').collect();
    if !words.iter().all(|w| is_shell_word(w)) {
        return false;
    }
    match words.as_slice() {
        ["pm", "grant", p, perm] => is_own_package(p) && perm.starts_with("android.permission."),
        ["appops", "set", p, op, "allow"] => {
            is_own_package(p) && op.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
        }
        ["cmd", "notification", "allow_dnd", p] => is_own_package(p),
        ["cmd", "notification", "allow_listener", component] => component
            .split_once('/')
            .is_some_and(|(p, rest)| is_own_package(p) && !rest.is_empty()),
        _ => false,
    }
}

pub mod mic {
    /// 由流式发送其麦克风的手机提供。
    pub const STREAM: &str = "mic.stream";
    /// 由接收手机麦克风的 PC 提供。
    pub const LISTEN: &str = "mic.listen";
    pub const SERVICE: &str = "mic";
    pub const OP_PCM: &str = "pcm";
    pub const VERSION: u32 = 1;
    /// 流重置码：麦克风已停止。
    pub const STOPPED: u32 = 13;
}

pub mod webcam {
    /// 由把摄像头作为摄像头流发送的手机提供。
    pub const STREAM: &str = "camera.stream";
    /// 由接收并解码手机摄像头流的 PC 提供。
    pub const VIRTUAL: &str = "camera.virtual";
    /// 接收方可以解码 HEVC 摄像头流。缺省表示只支持 H.264。
    pub const HEVC: &str = "camera.virtual.hevc";
    /// 由已注册 Windows 虚拟摄像头 COM 插件的 PC 提供。
    pub const ADDON_VCAM: &str = "addon.vcam";
    pub const SERVICE: &str = "webcam";
    pub const OP_VIDEO: &str = "video";
    pub const VERSION: u32 = 1;
    /// 流重置码：摄像头已停止。
    pub const STOPPED: u32 = 12;
    pub const H264: &str = "h264";
    pub const H265: &str = "h265";
    pub const CAMERA_BACK: &str = "back";
    pub const CAMERA_FRONT: &str = "front";
}

fn default_webcam_camera() -> String {
    webcam::CAMERA_BACK.to_owned()
}

fn default_webcam_fps() -> u32 {
    30
}

fn default_webcam_bitrate() -> u32 {
    6_000_000
}

/// `webcam.start` 的消息体：请已配对的手机流式发送摄像头画面（或
/// 在已发送时更新摄像头/分辨率）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebcamStart {
    /// `"back"` 或 `"front"`。
    #[serde(default = "default_webcam_camera")]
    pub camera: String,
    /// 请求的帧宽（像素，如 1280、1920、3840）。
    pub width: u32,
    /// 请求的帧高（像素，如 720、1080、2160）。
    pub height: u32,
    /// 目标帧率（`1..=60`）。
    #[serde(default = "default_webcam_fps")]
    pub fps: u32,
    /// 目标比特率（每秒比特，`100_000..=50_000_000`）。
    #[serde(default = "default_webcam_bitrate")]
    pub bitrate: u32,
}

impl Default for WebcamStart {
    fn default() -> Self {
        Self {
            camera: default_webcam_camera(),
            width: 1280,
            height: 720,
            fps: default_webcam_fps(),
            bitrate: default_webcam_bitrate(),
        }
    }
}

impl WebcamStart {
    pub fn is_valid(&self) -> bool {
        (self.camera == webcam::CAMERA_BACK || self.camera == webcam::CAMERA_FRONT)
            && (320..=3840).contains(&self.width)
            && (240..=2160).contains(&self.height)
            && (1..=60).contains(&self.fps)
            && (100_000..=50_000_000).contains(&self.bitrate)
    }
}

/// 摄像头流的格式（`PacketKind::Config` 包的 payload，CBOR 编码）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebcamConfig {
    /// `"h264"` 或 `"h265"`（仅当接收方声明了 webcam::HEVC 时）。
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// `"back"` 或 `"front"`。
    #[serde(default = "default_webcam_camera")]
    pub camera: String,
    /// 每秒帧数。
    #[serde(default = "default_webcam_fps")]
    pub fps: u32,
    /// 所用摄像头能流式发送的最高分辨率（按其短边）：能 4K 时为
    /// 2160，否则 1080。0.1.5 之前的手机不说这个，
    /// 被要求 4K 而做不到时会自行回退到 1080p。
    #[serde(default = "default_webcam_max_height")]
    pub max_height: u32,
}

fn default_webcam_max_height() -> u32 {
    2160
}

impl WebcamConfig {
    pub fn to_cbor(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = ciborium::into_writer(self, &mut out);
        out
    }

    pub fn from_cbor(bytes: &[u8]) -> Result<WebcamConfig, crate::ProtocolError> {
        ciborium::from_reader(bytes).map_err(|e| crate::ProtocolError::BadMessage(e.to_string()))
    }

    pub fn is_valid(&self) -> bool {
        matches!(self.codec.as_str(), webcam::H264 | webcam::H265)
            && (1..=8192).contains(&self.width)
            && (1..=8192).contains(&self.height)
            && (self.camera == webcam::CAMERA_BACK || self.camera == webcam::CAMERA_FRONT)
            && (1..=120).contains(&self.fps)
    }
}

// ---- 连续互通相机（docs/dev/protocol/v0.md §Continuity Camera） ----

pub mod continuity_camera {
    /// 由可按请求拍摄静态照片或扫描文档的手机提供。
    pub const CAPTURE: &str = "camera.capture";
    /// 由可请求并接收连续互通相机拍摄结果的 PC 提供。
    pub const RECEIVE: &str = "camera.continuity";

    /// 连续互通相机结果上传的 `stream` 头 `svc`。
    pub const SERVICE: &str = "camera";
    /// 发送拍摄的照片或扫描文档的 `stream` 头 `op`。
    pub const OP_RESULT: &str = "result";
    pub const VERSION: u32 = 1;

    /// 在 `camera` / `result` 流上、原始图像字节之前发送的流帧类型。
    pub const RESULT_META: &str = "camera.capture.meta";

    /// 拍摄模式的字符串取值。
    pub const MODE_PHOTO: &str = "photo";
    pub const MODE_SCAN: &str = "scan";

    /// 连续互通相机拍摄的最大图像 payload 大小（32 MiB）。
    pub const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
    /// 请求 ID 的最大字节长度。
    pub const MAX_ID_BYTES: usize = 64;
    /// 文件名的最大字节长度。
    pub const MAX_NAME_BYTES: usize = 255;
}

/// 连续互通相机拍摄请求的模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CameraCaptureMode {
    /// 拍摄一张高分辨率照片。
    Photo,
    /// 拍摄并做透视校正/对比度增强的文档扫描。
    Scan,
}

impl CameraCaptureMode {
    /// 线格式/显示用的字符串（`"photo"` 或 `"scan"`）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Photo => continuity_camera::MODE_PHOTO,
            Self::Scan => continuity_camera::MODE_SCAN,
        }
    }

    /// 解析 `"photo"` 或 `"scan"`（不区分大小写）。
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            continuity_camera::MODE_PHOTO => Some(Self::Photo),
            continuity_camera::MODE_SCAN => Some(Self::Scan),
            _ => None,
        }
    }
}

/// `camera.capture.request`：PC 请已配对的手机打开相机界面并拍摄照片或扫描。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraCaptureRequest {
    pub request_id: String,
    pub mode: CameraCaptureMode,
}

/// `camera.capture.ok`：手机确认拍摄界面已启动。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraCaptureOk {
    pub request_id: String,
}

/// `camera.capture.cancel`：任一侧取消进行中的拍摄请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraCaptureCancel {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `camera.capture.meta`：在 `camera` / `result` 流上、原始图像字节之前发送的头帧。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraCaptureResultMeta {
    pub request_id: String,
    pub mode: CameraCaptureMode,
    pub file_name: String,
    /// `"image/jpeg"` 或 `"image/png"`。
    pub mime: String,
    pub size: u64,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

// ---- 消息（docs/dev/protocol/sms.md） ----

pub mod sms {
    /// 由共享其短信的手机提供。
    pub const READ: &str = "sms.read";
    /// 由可按 PC 请求发送短信的手机提供。
    pub const SEND: &str = "sms.send";
    /// 由展示短信的 PC 提供。
    pub const SHOW: &str = "sms.show";
    /// 由列出其发短信所用 SIM（`sms.sims`）并在 PC 所选那张上
    /// 发送（`sms.send` 的 `sim`）的手机提供。
    pub const SIMS: &str = "sms.sims";
    /// 由按 PC 请求（`sms.mark_read`）在手机本身的短信里把会话的
    /// 文本标记为已读的手机提供。
    pub const MARK_READ: &str = "sms.mark_read";
    /// 由在 `sms.send` 带 `group` 请求时（#720）向多个号码发送
    /// 一条群发短信（MMS）的手机提供。不支持的手机会
    /// 分别向每个号码各发一条。
    pub const GROUP: &str = "sms.group";
    /// 由按 PC 请求（`sms.mark_unread`）在手机本身的短信里把会话最新
    /// 收到的文本标记为未读的手机提供。
    pub const MARK_UNREAD: &str = "sms.mark_unread";
    /// 由按 PC 请求（`sms.delete`）从手机本身的短信里删除会话或
    /// 消息的手机提供。
    pub const DELETE: &str = "sms.delete";
    /// 一条 `sms.delete` 最多指定的消息数。
    pub const MAX_DELETE: usize = 100;
    /// 一条应答中会话或消息的最大数量。
    pub const MAX_PAGE: u32 = 100;
    /// 从 PC 发送的一条文本的最大字节数。
    pub const MAX_SEND_BYTES: usize = 8 * 1024;
    /// 最多收件人数。
    pub const MAX_RECIPIENTS: usize = 20;
    /// 消息中的图片，用 `sms.part` 获取，最大字节数。
    pub const MAX_PART_BYTES: usize = 900 * 1024;
    /// 一条 `sms.send` 消息中最多图片附件数。
    pub const MAX_ATTACHMENTS: usize = 1;
    /// 随 `sms.send` 发送的图片（MMS）的最大字节数。
    pub const MAX_ATTACHMENT_BYTES: usize = MAX_PART_BYTES;
    /// 会话的联系人照片：至多这么多字节的 JPEG。
    pub const MAX_PHOTO_BYTES: usize = 16 * 1024;
}

/// 一个会话，`sms.threads` 列出它的样子。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsThread {
    pub id: String,
    /// 对方的号码（多于一个：群组）。
    pub addresses: Vec<String>,
    /// 对应的联系人姓名，顺序相同（不是联系人时为空）。
    #[serde(default)]
    pub names: Vec<String>,
    /// 最新一条消息的文本（或描述，如 "Photo"）。
    #[serde(default)]
    pub snippet: String,
    /// 最新一条消息的时间，Unix 毫秒。
    pub date: i64,
    /// 未读消息数。
    #[serde(default)]
    pub unread: u32,
    /// 未读中，手机尚未标记为已见的那些（即有通知的，
    /// 而不是只是被留作未读的会话）。不区分二者的手机
    /// 不发送此字段：此时每个未读都算。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh: Option<u32>,
    /// 联系人的照片（单人会话），JPEG。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub photo: Option<Vec<u8>>,
}

/// 绝不打印号码、姓名或文本（协议 v0 §11）。
impl std::fmt::Debug for SmsThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmsThread")
            .field("id", &self.id)
            .field("people", &self.addresses.len())
            .field("unread", &self.unread)
            .finish_non_exhaustive()
    }
}

/// 消息中的一张图片（或其它附件）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsPart {
    /// 用 `sms.part` 获取。
    pub id: String,
    pub mime: String,
    #[serde(default)]
    pub size: u64,
}

/// 会话中的一条消息。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessage {
    pub id: String,
    pub thread: String,
    /// 谁发的（收到的），或收件人（发出的）。
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub body: String,
    /// Unix 毫秒。
    pub date: i64,
    /// 从此手机发出（false：收到）。
    #[serde(default)]
    pub outgoing: bool,
    /// 对发出的消息：`sent`、`pending` 或 `failed`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<SmsPart>,
    /// 它通过哪张 SIM 收发（取自 `sms.sims` 的 id），
    /// 手机知道时给出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim: Option<String>,
}

/// 绝不打印号码或文本（协议 v0 §11）。
impl std::fmt::Debug for SmsMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmsMessage")
            .field("id", &self.id)
            .field("thread", &self.thread)
            .field("outgoing", &self.outgoing)
            .field("parts", &self.parts.len())
            .finish_non_exhaustive()
    }
}

/// `sms.threads` 的消息体：最近的会话，最新的在前。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsThreadsGet {
    pub limit: u32,
}

/// 对 `sms.threads` 的应答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsThreads {
    pub threads: Vec<SmsThread>,
}

/// `sms.messages` 的消息体：`before` 之前的会话消息
/// （Unix 毫秒；缺省时取最新），最新的在前。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessagesGet {
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
    pub limit: u32,
}

/// 对 `sms.messages` 的应答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessages {
    pub messages: Vec<SmsMessage>,
}

/// 随 `sms.send` 发送的图片附件（MMS）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsAttachment {
    /// `"image/jpeg"` 或 `"image/png"`。
    pub mime: String,
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

impl std::fmt::Debug for SmsAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmsAttachment")
            .field("mime", &self.mime)
            .field("bytes", &self.data.len())
            .finish()
    }
}

impl SmsAttachment {
    pub fn is_valid(&self) -> bool {
        matches!(
            self.mime.as_str(),
            "image/jpeg"
                | "image/png"
                | "image/gif"
                | "image/webp"
                | "audio/mp4"
                | "audio/m4a"
                | "audio/aac"
                | "audio/mpeg"
                | "audio/ogg"
                | "audio/wav"
                | "audio/amr"
                | "audio/3gpp"
        ) && !self.data.is_empty()
            && self.data.len() <= sms::MAX_ATTACHMENT_BYTES
    }
}

/// `sms.send` 的消息体。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsSend {
    pub to: Vec<String>,
    #[serde(default)]
    pub body: String,
    /// 可选的一个或多个图片附件，作为 MMS 发送。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<SmsAttachment>,
    /// 用哪张 SIM 发送（取自 `sms.sims` 的 id）；缺省时
    /// 用手机的默认 SIM。此前版本的手机用默认 SIM 发送。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim: Option<String>,
    /// 向 `to` 中所有人发一条群发短信（MMS，因此回复会发到群里），
    /// 而不是给每人各发一条（#720）。仅发给声明了 `sms.group` 的手机：
    /// 此前版本的手机忽略它并各发一条。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub group: bool,
}

/// 绝不打印号码或文本（协议 v0 §11）。
impl std::fmt::Debug for SmsSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmsSend")
            .field("to", &self.to.len())
            .field("bytes", &self.body.len())
            .field("attachments", &self.attachments.len())
            .field("sim", &self.sim)
            .field("group", &self.group)
            .finish()
    }
}

impl SmsSend {
    pub fn is_valid(&self) -> bool {
        self.sim.as_deref().is_none_or(is_valid_sim_id)
            && (1..=sms::MAX_RECIPIENTS).contains(&self.to.len())
            && self.to.iter().all(|a| (1..=64).contains(&a.trim().len()))
            && (!self.body.trim().is_empty() || !self.attachments.is_empty())
            && self.body.len() <= sms::MAX_SEND_BYTES
            && self.attachments.len() <= sms::MAX_ATTACHMENTS
            && self.attachments.iter().all(SmsAttachment::is_valid)
    }
}

/// `sms.part` 的消息体：发送这个附件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsPartGet {
    pub id: String,
}

/// 对 `sms.part` 的应答。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsPartData {
    pub mime: String,
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

impl std::fmt::Debug for SmsPartData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmsPartData")
            .field("mime", &self.mime)
            .field("bytes", &self.data.len())
            .finish()
    }
}

/// `sms.mark_read` 的消息体：把这个会话收到的文本标记为已读。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMarkRead {
    pub thread: String,
}

impl SmsMarkRead {
    /// 会话是手机为它分配的号码：只含数字。
    pub fn is_valid(&self) -> bool {
        (1..=18).contains(&self.thread.len()) && self.thread.bytes().all(|b| b.is_ascii_digit())
    }
}

/// 一条消息的 id，与 `sms.messages` 列出的形式一致：普通短信为
/// `sms:`，图片消息为 `mms:`，后面是该消息的数字编号。
fn is_message_id(id: &str) -> bool {
    let digits = id
        .strip_prefix("sms:")
        .or_else(|| id.strip_prefix("mms:"))
        .unwrap_or_default();
    (1..=18).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// `sms.mark_unread` 的消息体：把这个会话最新收到的文本
/// 标记为未读，或把 `message`（取自 `sms.messages` 的 id）所指的收到文本标记为未读。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMarkUnread {
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl SmsMarkUnread {
    /// 只允许数字：只有数字（以及 `mms:`）才能进入手机的 shell。
    pub fn is_valid(&self) -> bool {
        SmsMarkRead {
            thread: self.thread.clone(),
        }
        .is_valid()
            && self.message.as_deref().is_none_or(is_message_id)
    }
}

/// `sms.delete` 的消息体：从手机本身的短信中删除一个会话，或
/// 只删除所指的那些消息。不可撤销。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsDelete {
    pub thread: String,
    /// 来自 `sms.messages` 的消息 id；为空表示整个会话。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
    /// 删除整个会话时使用，且此时必填：PC 展示过的最新一条消息的日期
    /// （毫秒），这样那之后到达的短信不会被不知情地删除。手机会保留
    /// 该秒结束之后的所有内容。绝不与 `messages` 同时发送。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
}

impl SmsDelete {
    /// 只允许数字，且不是长列表：只有数字（以及 `mms:`）才能
    /// 进入手机的 shell。整个会话总会带 `before`，
    /// 因此不会有删除会话却没有边界；指定了消息时
    /// 则绝不带它。
    pub fn is_valid(&self) -> bool {
        let bounded = if self.messages.is_empty() {
            self.before.is_some_and(|before| before > 0)
        } else {
            self.before.is_none()
        };
        SmsMarkRead {
            thread: self.thread.clone(),
        }
        .is_valid()
            && bounded
            && self.messages.len() <= sms::MAX_DELETE
            && self.messages.iter().all(|id| is_message_id(id))
    }
}

/// `sms.changed` 的消息体：此会话（或任意会话，
/// 缺省时）中发生变化的消息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsChanged {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}

// ---- 通话（docs/dev/protocol/calls.md） ----

pub mod calls {
    /// 由上报其通话的手机提供。
    pub const STATE: &str = "call.state";
    /// 由可按 PC 请求接听和拒接来电的手机提供。
    pub const CONTROL: &str = "call.control";
    /// 由展示通话的 PC 提供。
    pub const SHOW: &str = "call.show";
    /// 由可按 PC 请求控制进行中通话（静音、扬声器、
    /// 保持、拨号盘）的手机提供。
    pub const IN_CALL: &str = "call.incall";
    /// 由从通话记录列出最近通话的手机提供。
    pub const LOG: &str = "call.log";
    /// 由可按 PC 请求拨打电话（或打开拨号盘）的手机提供。
    pub const DIAL: &str = "call.dial";
    /// 由列出其 SIM（`call.sims`）并在 PC 所选那张上拨号
    /// （`call.dial` 的 `sim`）的手机提供。
    pub const SIMS: &str = "call.sims";
    /// 由把通话声音送到 PC、并把 PC 麦克风送入通话的手机
    /// 提供（`call.audio.start`）。
    pub const AUDIO: &str = "call.audio";
    /// 通话声音的流服务；`downlink` 为手机到 PC（对方），
    /// `uplink` 为 PC 到手机（PC 的麦克风）。
    pub const AUDIO_SERVICE: &str = "calls";
    pub const OP_DOWNLINK: &str = "downlink";
    pub const OP_UPLINK: &str = "uplink";
    /// 由播放 PC 的测试声音并回传、不涉及通话的手机提供
    /// （`call.audio.test.start`）：PC 的“测试通话音频”。
    pub const AUDIO_TEST: &str = "call.audio.test";
    /// 测试的流：`test-uplink` 为 PC 到手机（PC 的麦克风），
    /// `test-downlink` 为手机到 PC（同一声音的回传）。
    pub const OP_TEST_DOWNLINK: &str = "test-downlink";
    pub const OP_TEST_UPLINK: &str = "test-uplink";
    pub const AUDIO_VERSION: u32 = 1;
    /// 通话声音：16 kHz 单声道 16 位 PCM，双向。
    pub const AUDIO_RATE: u32 = 16_000;
    /// 流重置码：通话声音已停止（或被拒绝）。
    pub const AUDIO_STOPPED: u32 = 14;
    /// 一条应答中 SIM（可拨打电话的手机账号）的最大数量。
    pub const MAX_SIMS: usize = 8;
    /// 来电者的照片：至多这么多字节的 JPEG。
    pub const MAX_PHOTO_BYTES: usize = 64 * 1024;
    /// 通话记录条目中的联系人照片：至多这么多字节的 JPEG。
    pub const MAX_LOG_PHOTO_BYTES: usize = 16 * 1024;
    /// 一条应答中通话记录条目的最大数量。
    pub const MAX_LOG_PAGE: u32 = 100;
    pub const MAX_ID_BYTES: usize = 64;
    pub const MAX_TEXT_BYTES: usize = 256;

    pub const RINGING: &str = "ringing";
    pub const ACTIVE: &str = "active";
    pub const ENDED: &str = "ended";

    pub const DIR_INCOMING: &str = "incoming";
    pub const DIR_OUTGOING: &str = "outgoing";
    pub const DIR_MISSED: &str = "missed";
    pub const DIR_REJECTED: &str = "rejected";

    pub const ANSWER: &str = "answer";
    pub const DECLINE: &str = "decline";
    pub const SILENCE: &str = "silence";
    pub const MUTE: &str = "mute";
    pub const UNMUTE: &str = "unmute";
    pub const SPEAKER: &str = "speaker";
    pub const EARPIECE: &str = "earpiece";
    pub const HOLD: &str = "hold";
    pub const UNHOLD: &str = "unhold";
    /// 一个拨号盘按键音：`digit` 取 `0`-`9`、`*`、`#` 之一。
    pub const DTMF: &str = "dtmf";
    pub const VOLUME_UP: &str = "volume_up";
    pub const VOLUME_DOWN: &str = "volume_down";
}

/// 进行中的通话，如手机所控制（配合 `call.incall`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CallControls {
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub speaker: bool,
    #[serde(default)]
    pub held: bool,
    /// 可以通话保持。
    #[serde(default)]
    pub can_hold: bool,
}

/// `call.state` 的消息体：手机上的一个通话开始响铃、被接听
/// 或已结束。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallState {
    /// 手机为此次通话分配的 ID，在它的每条消息中都相同。
    pub id: String,
    /// `ringing`、`active` 或 `ended`。
    pub state: String,
    /// 来电（false：手机用户拨出的）。
    #[serde(default = "yes")]
    pub incoming: bool,
    /// 来电者的号码（手机知道时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// 联系人的姓名（号码是联系人时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 联系人的照片（JPEG），仅在 `ringing` 时携带。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub photo: Option<Vec<u8>>,
    /// 配合 `ended`：响过但无人接听。
    #[serde(default)]
    pub missed: bool,
    /// 配合 `active`：接听时间，Unix 毫秒。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// 配合 `active`，手机控制该通话时：它的静音、扬声器
    /// 和保持。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<CallControls>,
    /// 通话所在的应用（`WhatsApp`、`Signal`……），非手机通话时才有
    /// （#434）。手机只在能通过该应用自己的按钮接听、
    /// 拒接并结束它时才发送；其声音留在手机上，
    /// 也没有静音、扬声器、保持或拨号盘。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// 配合 `ringing` 与错过的 `ended`：手机的“免打扰”是否
    /// 阻止此次通话在手机上响铃（#1058）。响铃时为 `false`
    /// （免打扰关闭，或来电者被免打扰放行）。不说此事的手机
    /// （0.1.6 及更早）为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
}

fn yes() -> bool {
    true
}

/// 绝不打印号码、姓名或照片（协议 v0 §11）。
impl std::fmt::Debug for CallState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallState")
            .field("id", &self.id)
            .field("state", &self.state)
            .field("incoming", &self.incoming)
            .field("missed", &self.missed)
            .finish_non_exhaustive()
    }
}

impl CallState {
    pub fn is_valid(&self) -> bool {
        let text_ok =
            |t: &Option<String>| t.as_ref().is_none_or(|t| t.len() <= calls::MAX_TEXT_BYTES);
        (1..=calls::MAX_ID_BYTES).contains(&self.id.len())
            && [calls::RINGING, calls::ACTIVE, calls::ENDED].contains(&self.state.as_str())
            && text_ok(&self.number)
            && text_ok(&self.name)
            && text_ok(&self.app)
            && self
                .photo
                .as_ref()
                .is_none_or(|p| p.len() <= calls::MAX_PHOTO_BYTES)
    }
}

/// `call.action` 的消息体：接听、拒接或静音响铃中的通话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallAction {
    pub id: String,
    pub action: String,
    /// 配合 `dtmf`：那个按键。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digit: Option<String>,
}

/// `digit` 是否为拨号盘按键（`0`-`9`、`*`、`#`）。
pub fn is_dtmf_digit(digit: &str) -> bool {
    digit.len() == 1
        && digit
            .chars()
            .all(|c| c.is_ascii_digit() || c == '*' || c == '#')
}

/// 手机通话记录中的一次通话（`call.log`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLogEntry {
    pub id: String,
    /// 谁来电，或打给谁（隐藏号码时为空）。
    #[serde(default)]
    pub number: String,
    /// 联系人的姓名（号码是联系人时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `incoming`、`outgoing`、`missed` 或 `rejected`。
    pub direction: String,
    /// 通话开始时间，Unix 毫秒。
    pub date: i64,
    /// 通话秒数（未接或未接听时为 `0`）。
    #[serde(default)]
    pub duration: u32,
    /// 联系人的照片（JPEG，至多 16 KiB）。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub photo: Option<Vec<u8>>,
}

/// 绝不打印号码、姓名或照片（协议 v0 §11）。
impl std::fmt::Debug for CallLogEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallLogEntry")
            .field("id", &self.id)
            .field("direction", &self.direction)
            .field("duration", &self.duration)
            .finish_non_exhaustive()
    }
}

/// `call.log` 的消息体：`before` 之前的最近通话（Unix 毫秒；
/// 缺省时取最新），最新的在前。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLogGet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
    pub limit: u32,
}

/// 对 `call.log` 的应答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLog {
    pub entries: Vec<CallLogEntry>,
}

/// `call.log.changed` 的消息体。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLogChanged {}

/// `call.dial` 的消息体：请手机拨打 `number`，提供 `sim` 时
/// 用该 SIM（`call.sims` 中的 `id`）。此前版本的手机忽略 `sim`
/// 并使用自己的默认值。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallDial {
    pub number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim: Option<String>,
}

/// 绝不打印号码（协议 v0 §11）。
impl std::fmt::Debug for CallDial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallDial")
            .field("bytes", &self.number.len())
            .field("sim", &self.sim)
            .finish()
    }
}

impl CallDial {
    pub fn is_valid(&self) -> bool {
        !self.number.trim().is_empty()
            && self.number.len() <= calls::MAX_TEXT_BYTES
            && !self.number.chars().any(char::is_control)
            && self.sim.as_deref().is_none_or(is_valid_sim_id)
    }
}

/// `call.audio.start` 的消息体：把此次通话的声音送到 PC。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallAudioStart {
    pub id: String,
}

impl CallAudioStart {
    pub fn is_valid(&self) -> bool {
        !self.id.is_empty() && self.id.len() <= calls::MAX_ID_BYTES
    }
}

fn is_valid_sim_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= calls::MAX_ID_BYTES && !id.chars().any(char::is_control)
}

/// 手机拨打电话的一种方式（`call.sims`）：一张 SIM，或一个通话应用
/// （如 SIP 账号）。`label` 是 Android 显示的文案（"SIM 1 · Airtel"）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSim {
    pub id: String,
    pub label: String,
}

/// 对 `call.sims` 的应答（空消息体表示请求）：手机的 SIM，以及
/// 不询问时默认使用的那张（若有）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSims {
    pub sims: Vec<CallSim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

impl CallSims {
    pub fn is_valid(&self) -> bool {
        self.sims.len() <= calls::MAX_SIMS
            && self.sims.iter().all(|s| {
                is_valid_sim_id(&s.id)
                    && s.label.len() <= calls::MAX_TEXT_BYTES
                    && !s.label.chars().any(char::is_control)
            })
            && self
                .default
                .as_deref()
                .is_none_or(|d| self.sims.iter().any(|s| s.id == d))
    }
}

// ---- 联系人（docs/dev/protocol/contacts.md） ----

pub mod contacts {
    /// 由共享其联系人的手机提供。
    pub const READ: &str = "contacts.read";
    /// 由展示联系人的 PC 提供。
    pub const SHOW: &str = "contacts.show";
    /// 一条应答中联系人的最大数量。
    pub const MAX_PAGE: u32 = 200;
    /// 搜索词的最大字节数。
    pub const MAX_QUERY_BYTES: usize = 256;
    /// 一个联系人最多电话号码数。
    pub const MAX_NUMBERS: usize = 16;
    /// 联系人的照片：至多这么多字节的 JPEG。
    pub const MAX_PHOTO_BYTES: usize = 16 * 1024;
}

/// 联系人上的一个电话号码。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactNumber {
    pub number: String,
    /// 可选的类型/标签，如 `"mobile"`、`"home"`、`"work"`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// 绝不打印号码或标签（协议 v0 §11）。
impl std::fmt::Debug for ContactNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContactNumber").finish_non_exhaustive()
    }
}

/// 手机上的一个联系人（`contacts.list`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub numbers: Vec<ContactNumber>,
    /// 在手机上标星/收藏。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starred: bool,
    /// 小尺寸 JPEG 缩略图（至多 16 KiB）。
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub photo: Option<Vec<u8>>,
}

/// 绝不打印姓名、号码或照片（协议 v0 §11）。
impl std::fmt::Debug for Contact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Contact")
            .field("id", &self.id)
            .field("numbers", &self.numbers.len())
            .field("starred", &self.starred)
            .finish_non_exhaustive()
    }
}

/// `contacts.list` 请求的消息体。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactsListGet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: u32,
    pub limit: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 绝不打印搜索词（协议 v0 §11）。
impl std::fmt::Debug for ContactsListGet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContactsListGet")
            .field("has_query", &self.query.is_some())
            .field("offset", &self.offset)
            .field("limit", &self.limit)
            .finish()
    }
}

/// 对 `contacts.list` 的应答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactsList {
    pub contacts: Vec<Contact>,
}

/// `contacts.changed` 的消息体。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactsChanged {}

// ---- 照片（docs/dev/protocol/photos.md） ----

pub mod photos {
    /// 由会通告新照片（并能读取它们）的手机提供。
    pub const READ: &str = "photos.read";
    /// 由展示通告的照片与手机相册的 PC 提供。
    pub const SHOW: &str = "photos.show";
    /// 由仅在用户在手机上确认之后才把 PC 要删除的照片移到回收站的手机提供
    /// （Google Play 版本）：此时 `photos.delete` 立刻回答 `0`，
    /// 由 PC 提示用户去看手机。
    pub const DELETE_ASKS: &str = "photos.delete.ask";
    /// 照片 ID 的最大字节数。
    pub const MAX_ID_BYTES: usize = 64;
    /// 预览或缩略图：至多这么多字节的 JPEG。
    pub const MAX_THUMB_BYTES: usize = 96 * 1024;
    /// 一条 `photos.list` 应答中最多条目数。
    pub const MAX_PAGE: u32 = 200;
    /// 一次 `photos.thumbs` 批次中最多缩略图数。
    pub const MAX_THUMB_BATCH: usize = 24;
    /// 一次 `photos.get` 传输中最多完整条目数。
    pub const MAX_GET_ITEMS: usize = 200;
    /// `photos.get` 在 `shows` 中最多列出的格式数，以及单个格式的最大长度。
    pub const MAX_SHOWS: usize = 64;
    pub const MAX_SHOW_BYTES: usize = 16;
}

/// `photos.new` 的消息体：手机上刚出现一张照片或截图。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoNew {
    /// 手机为它分配的 ID；用 `photos.get` 请求该照片。
    pub id: String,
    pub name: String,
    pub size: u64,
    /// 拍摄时间，Unix 秒。
    pub taken: i64,
    /// 是截图而非照片。
    #[serde(default)]
    pub screenshot: bool,
    /// 一张小尺寸 JPEG 预览。
    #[serde(with = "serde_bytes")]
    pub thumb: Vec<u8>,
}

/// 绝不打印名称或图片（协议 v0 §11）。
impl std::fmt::Debug for PhotoNew {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotoNew")
            .field("id", &self.id)
            .field("size", &self.size)
            .field("screenshot", &self.screenshot)
            .field("thumb", &self.thumb.len())
            .finish_non_exhaustive()
    }
}

impl PhotoNew {
    pub fn is_valid(&self) -> bool {
        is_valid_photo_id(&self.id)
            && is_valid_file_name(&self.name)
            && self.thumb.len() <= photos::MAX_THUMB_BYTES
    }
}

/// 照片 ID 是否为 1-64 个可打印 ASCII 字符，且不含路径分隔符或 `..`。
pub fn is_valid_photo_id(id: &str) -> bool {
    (1..=photos::MAX_ID_BYTES).contains(&id.len())
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'/' && b != b'\\')
}

/// 手机上的一个相册（`photos.albums.list`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoAlbum {
    /// 手机上的相册 bucket 标识。
    pub id: String,
    /// 显示名称，如 `"Camera"`、`"Screenshots"`。
    pub name: String,
    /// 相册中的照片与视频数。
    pub count: u32,
    /// 最新条目的 ID，用于封面缩略图。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
}

/// 绝不打印相册名（协议 v0 §11）。
impl std::fmt::Debug for PhotoAlbum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotoAlbum")
            .field("id", &self.id)
            .field("count", &self.count)
            .finish_non_exhaustive()
    }
}

/// `photos.albums` 请求的消息体。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoAlbumsGet {}

/// 对 `photos.albums` 的应答（`photos.albums.list`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoAlbumsList {
    #[serde(default)]
    pub albums: Vec<PhotoAlbum>,
}

/// `photos.list` 的消息体：手机上的照片与视频（或 `album` 中的），
/// 最新的在前；提供 (`before`, `before_id`) 时从该条目之后开始
/// （上一页的最后一条），否则从最新开始。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoListGet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    /// 上一页最后一条的 `date`（Unix 毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
    /// 上一页最后一条的 `id`，这样与它日期相同的条目不会
    /// 被跳过或重复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_id: Option<String>,
    pub limit: u32,
}

impl std::fmt::Debug for PhotoListGet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotoListGet")
            .field("has_album", &self.album.is_some())
            .field("before", &self.before)
            .field("before_id", &self.before_id)
            .field("limit", &self.limit)
            .finish()
    }
}

/// `photos.items` 中的一张照片或视频。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoItem {
    pub id: String,
    pub name: String,
    /// 拍摄时间（Unix 毫秒），否则为保存时间。
    pub date: i64,
    pub size: u64,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// 视频时长，毫秒（照片为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
    /// 相册 bucket 标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
}

/// 绝不打印文件名（协议 v0 §11）。
impl std::fmt::Debug for PhotoItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotoItem")
            .field("id", &self.id)
            .field("date", &self.date)
            .field("size", &self.size)
            .field("video", &self.duration.is_some())
            .finish_non_exhaustive()
    }
}

/// 对 `photos.list` 的应答（`photos.items`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoItems {
    #[serde(default)]
    pub items: Vec<PhotoItem>,
}

/// `photos.thumbs` 的消息体：请求这些 ID 的小尺寸 JPEG 缩略图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoThumbsGet {
    pub ids: Vec<String>,
}

/// `photos.delete` 的消息体：把这些移到手机的回收站。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoDelete {
    pub ids: Vec<String>,
}

/// `photos.deleted` 的消息体：移走了多少。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotosDeleted {
    pub count: u32,
}

/// `photos.thumbs.list` 中的一张缩略图。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoThumb {
    pub id: String,
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

/// 绝不打印缩略图字节（协议 v0 §11）。
impl std::fmt::Debug for PhotoThumb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotoThumb")
            .field("id", &self.id)
            .field("bytes", &self.data.len())
            .finish()
    }
}

/// 对 `photos.thumbs` 的应答（`photos.thumbs.list`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoThumbsList {
    #[serde(default)]
    pub thumbs: Vec<PhotoThumb>,
}

/// `photos.get` 的消息体：发送一张（`id`）或几张（`ids`）照片或视频。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoGet {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    /// 用来展示，而非保存：询问方能够展示的静态图片格式，
    /// 小写文件扩展名（`jpg`、`png`）。其它格式的照片
    /// 在手机能制作时以 JPEG 形式提供。为空
    /// （以及 0.1.6 之前版本的应用）：按原样提供文件。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shows: Vec<String>,
}

impl PhotoGet {
    /// 清理后的 [`shows`](Self::shows)：小写、去掉前导点、
    /// 仅短 ASCII 词、去重，至多 [`photos::MAX_SHOWS`] 个。
    pub fn shown_formats(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for format in &self.shows {
            let format = format.trim().trim_start_matches('.').to_ascii_lowercase();
            let fine = !format.is_empty()
                && format.len() <= photos::MAX_SHOW_BYTES
                && format.bytes().all(|b| b.is_ascii_alphanumeric());
            if fine && !out.contains(&format) {
                out.push(format);
            }
            if out.len() == photos::MAX_SHOWS {
                break;
            }
        }
        out
    }

    /// 按顺序请求的条目 ID：先是 `id`（若设置），然后是 `ids`，各一次。
    pub fn requested_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(self.ids.len() + 1);
        for id in std::iter::once(&self.id).chain(&self.ids) {
            if !id.is_empty() && !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }
}

/// `photos.sending` 的消息体，即对 `photos.get` 的应答：带来
/// 这些文件的传输。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoSending {
    pub transfer: String,
}

/// `photos.changed` 的消息体。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotosChanged {}

/// 能力：告知并接收 SgLink 新版本（`event.update`）。
pub const UPDATE_HINT: &str = "update.hint";

/// `event.update` 的消息体：`channel` 上发布了新的 SgLink 构建。
/// 会检查更新的设备（通常是插着电的 PC）
/// 告诉它的对端，这样手机无需自己检查。只是提示：
/// 接收方在安装任何东西之前会自己检查该 channel 的源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateHint {
    /// `stable` 或 `nightly`。
    pub channel: String,
    pub version: String,
}

impl UpdateHint {
    /// 如果格式正确则返回该提示：已知的 channel，以及由数字、字母、
    /// 点和短横线组成的短版本号。
    pub fn sanitized(self) -> Option<Self> {
        let channel_ok = matches!(self.channel.as_str(), "stable" | "nightly");
        let version_ok = !self.version.is_empty()
            && self.version.len() <= 64
            && self
                .version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
        (channel_ok && version_ok).then_some(self)
    }
}

/// `link.open` 的消息体。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkOpen {
    pub url: String,
    /// 可选的人类可读标题（例如发送方媒体播放器中当前视频的标题）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// 绝不打印链接或标题（协议 v0 §11）。
impl std::fmt::Debug for LinkOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkOpen")
            .field("bytes", &self.url.len())
            .field("has_title", &self.title.is_some())
            .finish()
    }
}

/// `task.notify` 的限制（`docs/dev/protocol/actions.md`）。
pub mod task_notify {
    /// 任务标识的最大 UTF-8 字节数。
    pub const MAX_ID_BYTES: usize = 64;
    /// 任务标题的最大 Unicode 标量值数。
    pub const MAX_TITLE_CHARS: usize = 120;
    /// 每个 Node 跟踪的并发活跃任务上限。
    pub const MAX_ACTIVE: usize = 32;
}

/// `task.notify` 的消息体：发送到手机的实时或已完成的 PC 任务状态。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNotify {
    /// 发送方上被跟踪任务的稳定标识。
    pub id: String,
    /// 人类可读的任务名（如 `"cargo build --release"`）。
    pub title: String,
    /// 任务运行中为 `true`；已结束或被关闭时为 `false`。
    pub active: bool,
    /// 自任务开始以来的实际耗时（毫秒）。
    #[serde(default)]
    pub elapsed_ms: u64,
    /// 任务结束时的进程退出码（`active == false`）。
    /// `active == false` 且 `exit_code == None` 时，进行中的通知会被静默关闭。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// 绝不把任务标题打印到日志（协议 v0 §11）。
impl std::fmt::Debug for TaskNotify {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskNotify")
            .field("id", &self.id)
            .field("active", &self.active)
            .field("elapsed_ms", &self.elapsed_ms)
            .field("exit_code", &self.exit_code)
            .finish_non_exhaustive()
    }
}

impl TaskNotify {
    /// `id` 与 `title` 是否满足协议边界。
    pub fn is_valid(&self) -> bool {
        let id_ok = (1..=task_notify::MAX_ID_BYTES).contains(&self.id.len())
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'));
        let title_trimmed = self.title.trim();
        let title_ok = !title_trimmed.is_empty()
            && self.title.chars().count() <= task_notify::MAX_TITLE_CHARS
            && !self.title.chars().any(char::is_control);
        id_ok && title_ok && (!self.active || self.exit_code.is_none())
    }

    /// 把 [`TaskNotify`] 裁剪并净化到协议边界内；无效时返回 `None`。
    pub fn sanitized(mut self) -> Option<Self> {
        let id: String = self
            .id
            .bytes()
            .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
            .take(task_notify::MAX_ID_BYTES)
            .map(char::from)
            .collect();
        if id.is_empty() {
            return None;
        }
        let filtered_title: String = self.title.chars().filter(|c| !c.is_control()).collect();
        let mut title = filtered_title.trim().to_owned();
        truncate_chars(&mut title, task_notify::MAX_TITLE_CHARS);
        if title.is_empty() {
            return None;
        }
        self.id = id;
        self.title = title;
        if self.active {
            self.exit_code = None;
        }
        Some(self)
    }

    /// 把 `elapsed_ms` 格式化为 `"Took 38s"`、`"Took 4m 12s"` 或 `"Took 1h 04m"`。
    pub fn format_took(elapsed_ms: u64) -> String {
        let total_secs = elapsed_ms / 1000;
        let hours = total_secs / 3600;
        let mins = (total_secs % 3600) / 60;
        let secs = total_secs % 60;
        if hours > 0 {
            format!("Took {hours}h {mins:02}m")
        } else if mins > 0 {
            format!("Took {mins}m {secs:02}s")
        } else {
            format!("Took {secs}s")
        }
    }
}

// ---- 文件（docs/dev/protocol/files.md） ----

/// 文件服务及其唯一操作，用于流头。
pub mod files {
    pub const SERVICE: &str = "files";
    pub const OP_SEND: &str = "send";
    pub const VERSION: u32 = 1;
    pub const OFFER: &str = "files.offer";
    pub const ACCEPT: &str = "files.accept";
    pub const DONE: &str = "files.done";
    pub const RESUME: &str = "files.resume";
    pub const CANCEL: &str = "files.cancel";
    /// 已取消传输的流重置码。
    pub const CANCELLED: u32 = 10;
    /// 手动暂停传输的流重置码（接收方保留 `.part` 文件）。
    pub const PAUSED: u32 = 11;
    pub const MAX_FILES: usize = 5000;
    pub const MAX_NAME_BYTES: usize = 255;
    /// 文件的目录：最大字节数以及最大层级数。
    pub const MAX_FOLDER_BYTES: usize = 1024;
    pub const MAX_FOLDER_DEPTH: usize = 32;
    /// 由保存并转换语音录制的 PC 提供（`docs/dev/protocol/recorder.md`）。
    pub const RECORDER: &str = "recorder";
    /// 一段语音录制上的最大标记数。
    pub const MAX_MARKERS: usize = 256;
    /// 标记标签的最大 UTF-8 字节数。
    pub const MAX_MARKER_LABEL_BYTES: usize = 256;
}

/// 语音录制期间放置的带时间戳标记（`docs/dev/protocol/recorder.md`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingMarker {
    /// 距录制开始已过的毫秒数（不含暂停）。
    pub at_ms: u64,
    /// 标记的可选用户标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// 绝不打印标记的标签（协议 v0 §11）。
impl std::fmt::Debug for RecordingMarker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordingMarker")
            .field("at_ms", &self.at_ms)
            .field("has_label", &self.label.is_some())
            .finish()
    }
}

impl RecordingMarker {
    pub fn is_valid(&self) -> bool {
        self.label.as_ref().is_none_or(|l| {
            !l.trim().is_empty()
                && l.len() <= files::MAX_MARKER_LABEL_BYTES
                && !l.chars().any(char::is_control)
        })
    }
}

/// 一次提供中的一个文件。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    /// 发送文件夹时文件所在的目录：以 `/` 分隔的
    /// 名称，以所发文件夹自身的名字开头（`Trip/Day 1`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// 可选的小写 64 字符十六进制 BLAKE3 摘要，覆盖文件完整字节。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

/// 绝不打印名称（协议 v0 §11）。
impl std::fmt::Debug for FileEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileEntry")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl FileEntry {
    pub fn is_valid(&self) -> bool {
        is_valid_file_name(&self.name)
            && self.folder.as_deref().is_none_or(is_valid_folder)
            && self.blake3.as_deref().is_none_or(is_valid_blake3_hex)
    }
}

/// `files.offer` 的消息体。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesOffer {
    pub id: String,
    pub files: Vec<FileEntry>,
    /// 本次传输是语音录制时为 true（`docs/dev/protocol/recorder.md`）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recording: bool,
    /// 录制期间放置的带时间戳标记。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<RecordingMarker>,
    /// 发送方要求接收方在这份单独的受信任文档到达后
    /// 用操作系统默认应用打开它（Rich Handoff）时为 true。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open_on_arrival: bool,
}

/// 绝不打印文件名（协议 v0 §11）。
impl std::fmt::Debug for FilesOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilesOffer")
            .field("id", &self.id)
            .field("files", &self.files.len())
            .field("recording", &self.recording)
            .field("markers", &self.markers.len())
            .field("open_on_arrival", &self.open_on_arrival)
            .finish()
    }
}

/// `files.accept` 的消息体：每个文件已接收的字节数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesAccept {
    pub have: Vec<u64>,
}

/// `files.resume` 与 `files.cancel` 控制消息的消息体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesControl {
    pub id: String,
}

impl FilesControl {
    pub fn is_valid(&self) -> bool {
        is_valid_transfer_id(&self.id)
    }
}

/// 名称是否为规范允许的纯文件名（无路径、无
/// 控制字符，且不是 `.` 或 `..`）。
pub fn is_valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= files::MAX_NAME_BYTES
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
}

/// 目录是否为 1-32 个以 `/` 连接的合法名称，
/// 且不超过 [`files::MAX_FOLDER_BYTES`]。
pub fn is_valid_folder(folder: &str) -> bool {
    folder.len() <= files::MAX_FOLDER_BYTES
        && folder.split('/').count() <= files::MAX_FOLDER_DEPTH
        && folder.split('/').all(is_valid_file_name)
}

/// 字符串是否为 64 个 ASCII 十六进制字符的 BLAKE3 摘要。
pub fn is_valid_blake3_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 传输 ID 是否为 16-64 个 `[A-Za-z0-9_-]`。
pub fn is_valid_transfer_id(id: &str) -> bool {
    (16..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl FilesOffer {
    pub fn is_valid(&self) -> bool {
        let files_ok = if self.recording {
            self.files.len() == 1
                && self.files[0].folder.is_none()
                && self.markers.len() <= files::MAX_MARKERS
                && self.markers.iter().all(RecordingMarker::is_valid)
        } else {
            (1..=files::MAX_FILES).contains(&self.files.len()) && self.markers.is_empty()
        };
        let handoff_ok = !self.open_on_arrival
            || (!self.recording && self.files.len() == 1 && self.files[0].folder.is_none());
        is_valid_transfer_id(&self.id)
            && files_ok
            && handoff_ok
            && self.files.iter().all(FileEntry::is_valid)
    }

    pub fn total_size(&self) -> u64 {
        self.files
            .iter()
            .map(|f| f.size)
            .fold(0, u64::saturating_add)
    }
}

// ---- 剪贴板（docs/dev/protocol/clipboard.md） ----

/// 发送或接受的最大剪贴板文本，UTF-8 字节。
pub const CLIP_MAX_BYTES: usize = 512 * 1024;

/// `clip.set` 的消息体。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipSet {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtf: Option<String>,
    /// 密码之类的内容：接收方在自己的剪贴板上把它标记为私密，
    /// 并不留存记录。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
}

impl ClipSet {
    /// 文本与可选富文本字段是否在规范限制内。
    pub fn is_valid(&self) -> bool {
        if self.text.is_empty() {
            return false;
        }
        let html_len = self.html.as_ref().map_or(0, String::len);
        let rtf_len = self.rtf.as_ref().map_or(0, String::len);
        self.text
            .len()
            .saturating_add(html_len)
            .saturating_add(rtf_len)
            <= CLIP_MAX_BYTES
    }
}

/// 绝不打印内容（协议 v0 §11）。
impl std::fmt::Debug for ClipSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipSet")
            .field("bytes", &self.text.len())
            .field("has_html", &self.html.is_some())
            .field("has_rtf", &self.rtf.is_some())
            .finish()
    }
}

/// 剪贴板图片，走独立流。
pub mod clip {
    pub const SERVICE: &str = "clip";
    pub const OP_IMAGE: &str = "image";
    pub const VERSION: u32 = 1;
    pub const IMAGE: &str = "clip.image";
    /// 发送或接受的最大图片。
    pub const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
    /// 接收方接受的图片类型。
    pub const IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg"];
}

/// `clip.image` 的消息体：随后在流上跟随的内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipImage {
    /// `image/png` 或 `image/jpeg`。
    pub mime: String,
    pub size: u64,
}

impl ClipImage {
    /// 类型与大小是否在规范限制内。
    pub fn is_valid(&self) -> bool {
        clip::IMAGE_TYPES.contains(&self.mime.as_str())
            && (1..=clip::MAX_IMAGE_BYTES).contains(&self.size)
    }
}

/// 存储在信任库中、测试里交换的已配对设备身份。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerIdentity {
    pub id: DeviceId,
    pub device: DeviceInfo,
}

/// `remote.*` 的限制与线格式常量（`docs/dev/protocol/remote.md`）。
pub mod remote {
    /// 单字节 QUIC datagram 通道标签（`docs/dev/protocol/v0.md` §4）。
    pub const DATAGRAM_TAG: u8 = 0x01;
    /// [`DATAGRAM_TAG`] 之后接受的最大 datagram 正文。
    pub const MAX_DATAGRAM_BYTES: usize = 256;
    /// 最大相对指针步长（`dx` 或 `dy`），逻辑像素。
    pub const MAX_MOVE_DELTA: f32 = 4000.0;
    /// 最大滚动步长（`dx` 或 `dy`），滚轮格数。
    pub const MAX_SCROLL_DELTA: f32 = 200.0;
    /// 单个 `Text` 事件的最大 UTF-8 字节数。
    pub const MAX_TEXT_BYTES: usize = 256;
    /// 一次按键最多修饰键数。
    pub const MAX_MODS: usize = 4;
    /// 从 datagram 回退时使用的流服务与操作。
    pub const SERVICE: &str = "remote";
    pub const OP_MOTION: &str = "motion";
    pub const VERSION: u32 = 1;
    /// [`super::PadState`] 可持有的按键：Xbox 布局的，因此
    /// `0x0800`（那里未用）永不置位。
    pub const PAD_BUTTONS: u16 = 0xF7FF;
}

/// 某一时刻的整个游戏手柄，Xbox 布局
/// （`docs/dev/protocol/remote.md` §3.1）。每次更新都携带全部状态，
/// 因此途中丢失一次会被下一次补上。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadState {
    /// 按下的按键，XInput 位：`0x0001` 上、`0x0002` 下、`0x0004`
    /// 左、`0x0008` 右、`0x0010` start、`0x0020` back、`0x0040` 左
    /// 摇杆、`0x0080` 右摇杆、`0x0100` LB、`0x0200` RB、`0x0400`
    /// guide、`0x1000` A、`0x2000` B、`0x4000` X、`0x8000` Y。
    #[serde(default)]
    pub buttons: u16,
    /// 左右扳机，0（松开）到 255（按到底）。
    #[serde(default)]
    pub lt: u8,
    #[serde(default)]
    pub rt: u8,
    /// 摇杆，-32768 到 32767；与 XInput 一样 `y` 正值为上。
    #[serde(default)]
    pub lx: i16,
    #[serde(default)]
    pub ly: i16,
    #[serde(default)]
    pub rx: i16,
    #[serde(default)]
    pub ry: i16,
}

impl PadState {
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
    pub const UP: u16 = 0x0001;
    pub const DOWN: u16 = 0x0002;
    pub const LEFT: u16 = 0x0004;
    pub const RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LTHUMB: u16 = 0x0040;
    pub const RTHUMB: u16 = 0x0080;
    pub const LB: u16 = 0x0100;
    pub const RB: u16 = 0x0200;
    pub const GUIDE: u16 = 0x0400;

    pub fn is_valid(&self) -> bool {
        self.buttons & !remote::PAD_BUTTONS == 0
    }
}

/// PC 上的鼠标按键（`docs/dev/protocol/remote.md` §3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// 对 [`MouseButton`] 做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ButtonAction {
    Down,
    Up,
    Click,
}

/// [`RemoteInput::Key`] 按下期间按住的修饰键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyMod {
    Ctrl,
    Alt,
    Shift,
    Win,
}

/// 演示遥控器动作（`docs/dev/protocol/remote.md` §3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlideAction {
    Next,
    Previous,
    Start,
    Stop,
    Black,
}

/// [`RemoteInput::Key`] 接受的按键与快捷键。
pub mod remote_keys {
    use super::KeyMod;

    pub const ENTER: &str = "enter";
    pub const BACKSPACE: &str = "backspace";
    pub const TAB: &str = "tab";
    pub const ESCAPE: &str = "escape";
    pub const SPACE: &str = "space";
    pub const LEFT: &str = "left";
    pub const RIGHT: &str = "right";
    pub const UP: &str = "up";
    pub const DOWN: &str = "down";
    pub const HOME: &str = "home";
    pub const END: &str = "end";
    pub const PAGE_UP: &str = "page_up";
    pub const PAGE_DOWN: &str = "page_down";
    pub const DELETE: &str = "delete";
    pub const F1: &str = "f1";
    pub const F2: &str = "f2";
    pub const F3: &str = "f3";
    pub const F4: &str = "f4";
    pub const F5: &str = "f5";
    pub const F6: &str = "f6";
    pub const F7: &str = "f7";
    pub const F8: &str = "f8";
    pub const F9: &str = "f9";
    pub const F10: &str = "f10";
    pub const F11: &str = "f11";
    pub const F12: &str = "f12";
    pub const WIN: &str = "win";

    pub const NAMED: &[&str] = &[
        ENTER, BACKSPACE, TAB, ESCAPE, SPACE, LEFT, RIGHT, UP, DOWN, HOME, END, PAGE_UP, PAGE_DOWN,
        DELETE, F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, WIN,
    ];

    /// 常用快捷键别名（使用别名时 `mods` 必须为空）。
    pub const COPY: &str = "copy";
    pub const PASTE: &str = "paste";
    pub const CUT: &str = "cut";
    pub const UNDO: &str = "undo";
    pub const SELECT_ALL: &str = "select_all";
    pub const TASK_VIEW: &str = "task_view";
    pub const LOCK: &str = "lock";

    pub const SHORTCUTS: &[&str] = &[COPY, PASTE, CUT, UNDO, SELECT_ALL, TASK_VIEW, LOCK];

    /// `key` 与 `mods` 是否构成合法的 [`super::RemoteInput::Key`]。
    pub fn is_valid(key: &str, mods: &[KeyMod]) -> bool {
        if mods.len() > super::remote::MAX_MODS {
            return false;
        }
        // 拒绝重复的修饰键。
        for (i, m) in mods.iter().enumerate() {
            if mods[i + 1..].contains(m) {
                return false;
            }
        }
        if NAMED.contains(&key) {
            return true;
        }
        if SHORTCUTS.contains(&key) {
            return mods.is_empty();
        }
        // 单个 ASCII 小写字母或数字在至少搭配一个修饰键时
        // 合法（如 Ctrl+C、Win+L、Alt+1）。
        if let [b] = key.as_bytes() {
            return !mods.is_empty() && (b.is_ascii_lowercase() || b.is_ascii_digit());
        }
        false
    }
}

/// 超过两根手指的触控板手势，或捏合，按 PC
/// 自身触控板的方式执行（`input.gestures`，`docs/dev/protocol/remote.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchGesture {
    /// 三指轻触。
    Search,
    /// 四指轻触。
    Notifications,
    /// 三指或四指上滑。
    TaskView,
    /// 三指或四指下滑。
    ShowDesktop,
    /// 三指横滑：应用切换器打开并保持打开，直到
    /// [`TouchGesture::SwitcherDone`]，每次移动一个应用。
    SwitcherNext,
    SwitcherPrevious,
    /// 手指抬起：切换器中选中的应用被启用。
    SwitcherDone,
    /// 四指横滑。
    DesktopNext,
    DesktopPrevious,
    /// 两指张合，每次一步。
    ZoomIn,
    ZoomOut,
}

/// 从手机发送到 PC 的输入事件（`docs/dev/protocol/remote.md`）。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RemoteInput {
    /// 相对指针移动，逻辑像素（`dx` 向右，`dy` 向下）。
    /// 走 QUIC datagram（或 `remote/motion` 流），从不在
    /// 控制流上传输。
    Move { dx: f32, dy: f32 },
    /// 鼠标按键按下、抬起或点击。
    Button {
        button: MouseButton,
        action: ButtonAction,
    },
    /// 平滑或分步滚动，单位滚轮格（`dx` 向右，`dy` 垂直）。
    Scroll { dx: f32, dy: f32 },
    /// 键入的 Unicode 文本。
    Text { text: String },
    /// 命名按键、带修饰键的按键或快捷键。
    Key {
        key: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mods: Vec<KeyMod>,
    },
    /// 演示遥控器动作。
    Slide { action: SlideAction },
    /// 激光笔在 PC 主屏幕上的位置（`0.0..=1.0`）。
    Laser {
        on: bool,
        #[serde(default)]
        x: f32,
        #[serde(default)]
        y: f32,
    },
    /// 手机游戏手柄当前的状态。仅发给声明 `input.gamepad` 的 PC；
    /// 手柄打开期间重复发送，因此更新停止时 PC 会
    /// 松开一切。
    Pad { pad: PadState },
    /// 手机关闭了游戏手柄：PC 将其拔掉。
    #[serde(rename = "pad_off")]
    PadOff,
    /// 触控板手势。仅发给声明 `input.gestures` 的 PC。
    Gesture { gesture: TouchGesture },
}

/// 绝不打印键入的文本（协议 v0 §11）。
impl std::fmt::Debug for RemoteInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemoteInput::Move { dx, dy } => write!(f, "Move({dx}, {dy})"),
            RemoteInput::Button { button, action } => write!(f, "Button({button:?}, {action:?})"),
            RemoteInput::Scroll { dx, dy } => write!(f, "Scroll({dx}, {dy})"),
            RemoteInput::Text { text } => write!(f, "Text({} bytes)", text.len()),
            RemoteInput::Key { key, mods } if mods.is_empty() => write!(f, "Key({key})"),
            RemoteInput::Key { key, mods } => write!(f, "Key({mods:?}+{key})"),
            RemoteInput::Slide { action } => write!(f, "Slide({action:?})"),
            RemoteInput::Laser { on: false, .. } => f.write_str("Laser(off)"),
            RemoteInput::Laser { on: true, x, y } => write!(f, "Laser({x}, {y})"),
            RemoteInput::Pad { pad } => write!(f, "Pad({pad:?})"),
            RemoteInput::PadOff => f.write_str("PadOff"),
            RemoteInput::Gesture { gesture } => write!(f, "Gesture({gesture:?})"),
        }
    }
}

impl RemoteInput {
    pub fn is_valid(&self) -> bool {
        match self {
            RemoteInput::Move { dx, dy } => {
                dx.is_finite()
                    && dy.is_finite()
                    && dx.abs() <= remote::MAX_MOVE_DELTA
                    && dy.abs() <= remote::MAX_MOVE_DELTA
            }
            RemoteInput::Button { .. } => true,
            RemoteInput::Scroll { dx, dy } => {
                dx.is_finite()
                    && dy.is_finite()
                    && dx.abs() <= remote::MAX_SCROLL_DELTA
                    && dy.abs() <= remote::MAX_SCROLL_DELTA
            }
            RemoteInput::Text { text } => {
                !text.is_empty()
                    && text.len() <= remote::MAX_TEXT_BYTES
                    && !text.chars().any(char::is_control)
            }
            RemoteInput::Key { key, mods } => remote_keys::is_valid(key, mods),
            RemoteInput::Slide { .. } => true,
            RemoteInput::Laser { on, x, y } => {
                x.is_finite()
                    && y.is_finite()
                    && (!*on || ((0.0..=1.0).contains(x) && (0.0..=1.0).contains(y)))
            }
            RemoteInput::Pad { pad } => pad.is_valid(),
            RemoteInput::PadOff => true,
            RemoteInput::Gesture { .. } => true,
        }
    }

    /// 此事件是否可以在有损 QUIC datagram 中传输。
    pub fn is_datagram_allowed(&self) -> bool {
        matches!(
            self,
            RemoteInput::Move { .. }
                | RemoteInput::Scroll { .. }
                | RemoteInput::Laser { .. }
                | RemoteInput::Pad { .. }
        )
    }

    /// 此事件是否可以在 `remote.input` 控制请求中传输。
    /// 指针移动（`Move`）从不走控制流。
    pub fn is_control_allowed(&self) -> bool {
        !matches!(self, RemoteInput::Move { .. })
    }

    /// 编码为带 [`remote::DATAGRAM_TAG`] 前缀的 datagram。
    pub fn to_datagram(&self) -> Vec<u8> {
        let mut out = vec![remote::DATAGRAM_TAG];
        let _ = ciborium::into_writer(self, &mut out);
        out
    }

    /// 解码并校验带 [`remote::DATAGRAM_TAG`] 前缀的 datagram。
    pub fn from_datagram(bytes: &[u8]) -> Result<Self, crate::ProtocolError> {
        if bytes.first().copied() != Some(remote::DATAGRAM_TAG) {
            return Err(crate::ProtocolError::BadMessage(
                "unknown datagram channel tag".into(),
            ));
        }
        let body = &bytes[1..];
        if body.is_empty() || body.len() > remote::MAX_DATAGRAM_BYTES {
            return Err(crate::ProtocolError::FrameTooLarge(body.len()));
        }
        let input: Self = ciborium::from_reader(body)
            .map_err(|e| crate::ProtocolError::BadMessage(e.to_string()))?;
        if !input.is_valid() || !input.is_datagram_allowed() {
            return Err(crate::ProtocolError::BadMessage(
                "invalid remote input datagram".into(),
            ));
        }
        Ok(input)
    }
}

// ---- 手机开关（docs/dev/protocol/toggles.md） ----

/// `phone.toggles` 与 `phone.toggle.set` 的能力 ID。
pub mod toggles {
    pub const READ: &str = "toggles.read";
    pub const RINGER: &str = "toggles.ringer";
    pub const VOLUME: &str = "toggles.volume";
    pub const FLASHLIGHT: &str = "toggles.flashlight";
    pub const DND: &str = "toggles.dnd";
    pub const BRIGHTNESS: &str = "toggles.brightness";
    pub const WIFI: &str = "toggles.wifi";
    pub const BLUETOOTH: &str = "toggles.bluetooth";
    /// 打开或关闭定位（#746）。仅较新的手机：PC 只在
    /// 手机声明了该能力时显示这个开关。
    pub const LOCATION: &str = "toggles.location";
    /// 手机在“使用 PC 时安静”开启时声明 `PC_ACTIVE_WANT`，
    /// 并在断开时自行清除 `pc_active`，这样 PC 只需发送状态变化，
    /// 而不必每 30 秒刷新一次 `pc_active`（#852）。
    pub const PC_ACTIVE_OPT_IN: &str = "toggles.pc_active.opt_in";
    /// 手机现在想要 `pc_active` 更新（“使用 PC 时安静”已开启）。
    pub const PC_ACTIVE_WANT: &str = "toggles.pc_active.want";
    pub const SHOW: &str = "toggles.show";
}

/// `phone.toggle.set` 中的开关 ID。
pub mod toggle_ids {
    pub const DND: &str = "dnd";
    pub const RINGER: &str = "ringer";
    pub const FLASHLIGHT: &str = "flashlight";
    pub const VOLUME: &str = "volume";
    pub const BRIGHTNESS: &str = "brightness";
    pub const WIFI: &str = "wifi";
    pub const BLUETOOTH: &str = "bluetooth";
    pub const LOCATION: &str = "location";
    pub const HOTSPOT: &str = "hotspot";
    pub const PC_ACTIVE: &str = "pc_active";
    pub const ALL: &[&str] = &[
        DND, RINGER, FLASHLIGHT, VOLUME, BRIGHTNESS, WIFI, BLUETOOTH, LOCATION, HOTSPOT, PC_ACTIVE,
    ];
}

/// [`PhoneToggles::ringer`] 与 `phone.toggle.set`（`id = "ringer"`）的响铃模式。
pub mod ringer_modes {
    pub const RING: &str = "ring";
    pub const VIBRATE: &str = "vibrate";
    pub const SILENT: &str = "silent";
}

/// `phone.toggles` 的消息体（`docs/dev/protocol/toggles.md` §2.1）：手机的
/// 当前快捷设置状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneToggles {
    pub dnd: bool,
    /// `"ring"`、`"vibrate"` 或 `"silent"`。
    pub ringer: String,
    /// 手机没有闪光灯单元时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flashlight: Option<bool>,
    /// 媒体音量，`0..=100`。
    pub volume: u8,
    /// 屏幕亮度，`0..=100`。
    pub brightness: u8,
    pub wifi: bool,
    pub bluetooth: bool,
    /// 定位已开启（#746）；不共享它的手机为 `None`，并且
    /// 此时不写入线路，因此两端较旧的应用不受影响。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<bool>,
}

impl PhoneToggles {
    pub fn is_valid(&self) -> bool {
        matches!(
            self.ringer.as_str(),
            ringer_modes::RING | ringer_modes::VIBRATE | ringer_modes::SILENT
        ) && self.volume <= 100
            && self.brightness <= 100
    }

    /// 校验 `ringer`，并把 `volume` 与 `brightness` 限制到 `0..=100`。
    pub fn sanitized(mut self) -> Option<Self> {
        if !matches!(
            self.ringer.as_str(),
            ringer_modes::RING | ringer_modes::VIBRATE | ringer_modes::SILENT
        ) {
            return None;
        }
        self.volume = self.volume.min(100);
        self.brightness = self.brightness.min(100);
        Some(self)
    }
}

/// [`PhoneToggleSet`] 中的一个开关值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PhoneToggleValue {
    Bool(bool),
    Level(u8),
    Mode(String),
}

/// `phone.toggle.set` 的消息体（`docs/dev/protocol/toggles.md` §2.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneToggleSet {
    pub id: String,
    pub value: PhoneToggleValue,
}

impl PhoneToggleSet {
    /// 检查 `id` 是否为已知开关，`value` 是否为该开关
    /// 接受的类型与范围。
    pub fn is_valid(&self) -> bool {
        match (self.id.as_str(), &self.value) {
            (
                toggle_ids::DND
                | toggle_ids::FLASHLIGHT
                | toggle_ids::WIFI
                | toggle_ids::BLUETOOTH
                | toggle_ids::LOCATION
                | toggle_ids::HOTSPOT
                | toggle_ids::PC_ACTIVE,
                PhoneToggleValue::Bool(_),
            ) => true,
            (toggle_ids::VOLUME | toggle_ids::BRIGHTNESS, PhoneToggleValue::Level(n)) => *n <= 100,
            (toggle_ids::RINGER, PhoneToggleValue::Mode(m)) => {
                matches!(
                    m.as_str(),
                    ringer_modes::RING | ringer_modes::VIBRATE | ringer_modes::SILENT
                )
            }
            _ => false,
        }
    }
}

// ---- Deck（docs/dev/protocol/deck.md） ----

pub mod deck {
    /// 由共享其 Deck 布局与实时状态、并执行 Deck 动作的 PC 提供。
    pub const ACTIONS: &str = "deck.actions";
    /// 由共享其活动音频输出设备并接受 `pc.audio.set` 的 PC 提供。
    pub const PC_AUDIO: &str = "pc.audio";
    /// 由在 `deck.state` 中报告其 Wi-Fi 与蓝牙、并可按
    /// `pc.radio.set` 开关它们的 PC 提供（#636）。
    pub const PC_RADIOS: &str = "pc.radios";
    /// `DeckLayout` 中的最大页数。
    pub const MAX_PAGES: usize = 8;
    /// 单个 `DeckPage` 上的最大磁贴数。
    pub const MAX_TILES_PER_PAGE: usize = 24;
    /// 页或磁贴 ID 的最大字节数。
    pub const MAX_ID_BYTES: usize = 64;
    /// 页名或磁贴标签的最大 UTF-8 字节数。
    pub const MAX_LABEL_BYTES: usize = 64;
    /// `DeckState` 中活动音频输出设备的最大数量。
    pub const MAX_OUTPUT_DEVICES: usize = 32;
    /// `DeckState` 中同时处于开启状态的 `toggle` 磁贴的最大数量：每页每个磁贴都算。
    pub const MAX_TOGGLES_ON: usize = MAX_PAGES * MAX_TILES_PER_PAGE;
    /// 音频端点 ID 的最大字节数。
    pub const MAX_DEVICE_ID_BYTES: usize = 256;
    /// 音频端点友好名称的最大 UTF-8 字节数。
    pub const MAX_DEVICE_NAME_BYTES: usize = 128;
}

/// [`DeckTile::kind`] 的动作类型（`docs/dev/protocol/deck.md` §2.4）。
pub mod deck_kinds {
    pub const MEDIA_PLAY_PAUSE: &str = "media_play_pause";
    pub const MEDIA_NEXT: &str = "media_next";
    pub const MEDIA_PREVIOUS: &str = "media_previous";
    pub const VOLUME_UP: &str = "volume_up";
    pub const VOLUME_DOWN: &str = "volume_down";
    pub const VOLUME_MUTE: &str = "volume_mute";
    pub const MIC_MUTE: &str = "mic_mute";
    pub const LOCK_PC: &str = "lock_pc";
    pub const SHOW_DESKTOP: &str = "show_desktop";
    pub const SWITCH_WINDOW: &str = "switch_window";
    pub const SCREENSHOT: &str = "screenshot";
    pub const SHORTCUT: &str = "shortcut";
    pub const OPEN_URL: &str = "open_url";
    pub const TYPE_TEXT: &str = "type_text";
    pub const LAUNCH_APP: &str = "launch_app";
    pub const RUN_COMMAND: &str = "run_command";
    /// 重启 PC；手机会先询问（#490）。
    pub const RESTART_PC: &str = "restart_pc";
    /// 关闭 PC；手机会先询问（#490）。
    pub const SHUT_DOWN_PC: &str = "shut_down_pc";
    /// 连续执行多个动作，中间有停顿（#490）。
    pub const MACRO: &str = "macro";
    /// 交替开关：一个动作打开它，另一个关闭它，
    /// 磁贴会显示当前状态（`DeckState::toggles_on`，#640）。
    pub const TOGGLE: &str = "toggle";

    /// 手机按下前会询问的类型：它们会终止 PC 上正在运行的程序。
    pub fn needs_confirmation(kind: &str) -> bool {
        matches!(kind, RESTART_PC | SHUT_DOWN_PC)
    }

    pub const ALL: &[&str] = &[
        MEDIA_PLAY_PAUSE,
        MEDIA_NEXT,
        MEDIA_PREVIOUS,
        VOLUME_UP,
        VOLUME_DOWN,
        VOLUME_MUTE,
        MIC_MUTE,
        LOCK_PC,
        SHOW_DESKTOP,
        SWITCH_WINDOW,
        SCREENSHOT,
        SHORTCUT,
        OPEN_URL,
        TYPE_TEXT,
        LAUNCH_APP,
        RUN_COMMAND,
        RESTART_PC,
        SHUT_DOWN_PC,
        MACRO,
        TOGGLE,
    ];

    /// 动作类型的默认图标。
    pub fn default_icon(kind: &str) -> &'static str {
        use super::deck_icons::*;
        match kind {
            MEDIA_PLAY_PAUSE => PLAY,
            MEDIA_NEXT => SKIP_NEXT,
            MEDIA_PREVIOUS => SKIP_PREVIOUS,
            VOLUME_UP => VOLUME_UP,
            VOLUME_DOWN => VOLUME_DOWN,
            VOLUME_MUTE => VOLUME_OFF,
            MIC_MUTE => MIC,
            LOCK_PC => LOCK,
            SHOW_DESKTOP => DESKTOP,
            SWITCH_WINDOW => SWITCH_WINDOW,
            SCREENSHOT => SCREENSHOT,
            SHORTCUT => SHORTCUT,
            OPEN_URL => GLOBE,
            TYPE_TEXT => TEXT,
            LAUNCH_APP => APP,
            RUN_COMMAND => TERMINAL,
            RESTART_PC => RESTART,
            SHUT_DOWN_PC => POWER,
            MACRO => BOLT,
            TOGGLE => super::deck_icons::TOGGLE,
            _ => SPARKLE,
        }
    }

    /// 动作类型的默认颜色。
    pub fn default_color(kind: &str) -> &'static str {
        use super::deck_colors::*;
        match kind {
            MEDIA_PLAY_PAUSE => AMBER,
            MEDIA_NEXT | MEDIA_PREVIOUS => SLATE,
            VOLUME_UP | VOLUME_DOWN | VOLUME_MUTE => TEAL,
            MIC_MUTE => CORAL,
            LOCK_PC => RED,
            SHOW_DESKTOP | SWITCH_WINDOW => BLUE,
            SCREENSHOT => VIOLET,
            SHORTCUT => AMBER,
            OPEN_URL => BLUE,
            TYPE_TEXT => GREEN,
            LAUNCH_APP => TEAL,
            RUN_COMMAND => CORAL,
            RESTART_PC => AMBER,
            SHUT_DOWN_PC => RED,
            MACRO => VIOLET,
            TOGGLE => GREEN,
            _ => AMBER,
        }
    }

    /// 动作类型的默认标签。
    pub fn default_label(kind: &str) -> &'static str {
        match kind {
            MEDIA_PLAY_PAUSE => "Play / pause",
            MEDIA_NEXT => "Next",
            MEDIA_PREVIOUS => "Previous",
            VOLUME_UP => "Volume up",
            VOLUME_DOWN => "Volume down",
            VOLUME_MUTE => "Mute audio",
            MIC_MUTE => "Mic mute",
            LOCK_PC => "Lock PC",
            SHOW_DESKTOP => "Show desktop",
            SWITCH_WINDOW => "Switch window",
            SCREENSHOT => "Screenshot",
            SHORTCUT => "Shortcut",
            OPEN_URL => "Open website",
            TYPE_TEXT => "Type text",
            LAUNCH_APP => "Launch app",
            RUN_COMMAND => "Run command",
            RESTART_PC => "Restart",
            SHUT_DOWN_PC => "Shut down",
            MACRO => "Macro",
            TOGGLE => "On / off",
            _ => "Action",
        }
    }
}

/// [`DeckTile::icon`] 的固定图标标识符（`docs/dev/protocol/deck.md` §2.4）。
pub mod deck_icons {
    pub const PLAY: &str = "play";
    pub const PAUSE: &str = "pause";
    pub const SKIP_NEXT: &str = "skip_next";
    pub const SKIP_PREVIOUS: &str = "skip_previous";
    pub const VOLUME_UP: &str = "volume_up";
    pub const VOLUME_DOWN: &str = "volume_down";
    pub const VOLUME_OFF: &str = "volume_off";
    pub const MIC: &str = "mic";
    pub const MIC_OFF: &str = "mic_off";
    pub const LOCK: &str = "lock";
    pub const DESKTOP: &str = "desktop";
    pub const SWITCH_WINDOW: &str = "switch_window";
    pub const SCREENSHOT: &str = "screenshot";
    pub const SHORTCUT: &str = "shortcut";
    pub const GLOBE: &str = "globe";
    pub const TEXT: &str = "text";
    pub const APP: &str = "app";
    pub const TERMINAL: &str = "terminal";
    pub const SPARKLE: &str = "sparkle";
    pub const STAR: &str = "star";
    pub const POWER: &str = "power";
    pub const RESTART: &str = "restart";
    pub const BOLT: &str = "bolt";
    /// 一个开关：用于开/关磁贴（#640）。
    pub const TOGGLE: &str = "toggle";

    pub const ALL: &[&str] = &[
        PLAY,
        PAUSE,
        SKIP_NEXT,
        SKIP_PREVIOUS,
        VOLUME_UP,
        VOLUME_DOWN,
        VOLUME_OFF,
        MIC,
        MIC_OFF,
        LOCK,
        DESKTOP,
        SWITCH_WINDOW,
        SCREENSHOT,
        SHORTCUT,
        GLOBE,
        TEXT,
        APP,
        TERMINAL,
        SPARKLE,
        STAR,
        POWER,
        RESTART,
        BOLT,
        TOGGLE,
    ];
}

/// [`DeckTile::color`] 的固定颜色标识符（`docs/dev/protocol/deck.md` §2.4）。
pub mod deck_colors {
    pub const AMBER: &str = "amber";
    pub const CORAL: &str = "coral";
    pub const RED: &str = "red";
    pub const TEAL: &str = "teal";
    pub const GREEN: &str = "green";
    pub const BLUE: &str = "blue";
    pub const VIOLET: &str = "violet";
    pub const SLATE: &str = "slate";

    pub const ALL: &[&str] = &[AMBER, CORAL, RED, TEAL, GREEN, BLUE, VIOLET, SLATE];
}

/// Deck 页或磁贴 ID 是否为 1..=64 个 ASCII 字母数字、`_`、`-` 或 `.` 字符。
pub fn is_valid_deck_id(id: &str) -> bool {
    (1..=deck::MAX_ID_BYTES).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn is_valid_deck_label(s: &str) -> bool {
    let trimmed = s.trim();
    !trimmed.is_empty() && s.len() <= deck::MAX_LABEL_BYTES && !s.chars().any(char::is_control)
}

fn sanitize_deck_label(s: &str) -> Option<String> {
    let filtered: String = s.chars().filter(|c| !c.is_control()).collect();
    let trimmed = filtered.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut end = trimmed.len().min(deck::MAX_LABEL_BYTES);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let out = trimmed[..end].trim().to_owned();
    (!out.is_empty()).then_some(out)
}

/// [`DeckPage`] 中的一个磁贴（`docs/dev/protocol/deck.md` §2.1）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckTile {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub color: String,
    pub kind: String,
    /// 按它会在 PC 上执行 shell 命令，因此它像 `run_command` 磁贴一样
    /// 需要 `commands` 开关（带命令步骤的宏，#490）。
    /// 为 false 时省略。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_commands: bool,
    /// 用户为它设置的图片 ID，用来代替图标显示；
    /// 手机通过 `deck.image` 获取（#490）。没有时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

/// 绝不打印用户标签（协议 v0 §11）。
impl std::fmt::Debug for DeckTile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeckTile")
            .field("id", &self.id)
            .field("icon", &self.icon)
            .field("color", &self.color)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl DeckTile {
    pub fn is_valid(&self) -> bool {
        is_valid_deck_id(&self.id)
            && is_valid_deck_label(&self.label)
            && deck_icons::ALL.contains(&self.icon.as_str())
            && deck_colors::ALL.contains(&self.color.as_str())
            && deck_kinds::ALL.contains(&self.kind.as_str())
            && self.image.as_deref().is_none_or(deck_image::is_valid_id)
    }

    pub fn sanitized(self) -> Option<Self> {
        if !is_valid_deck_id(&self.id) || !deck_kinds::ALL.contains(&self.kind.as_str()) {
            return None;
        }
        let raw_label = sanitize_deck_label(&self.label)?;
        let label = match (self.kind.as_str(), raw_label.as_str()) {
            (deck_kinds::MEDIA_PLAY_PAUSE, "Play / Pause") => "Play / pause".into(),
            (deck_kinds::VOLUME_UP, "Volume Up") => "Volume up".into(),
            (deck_kinds::VOLUME_DOWN, "Volume Down") => "Volume down".into(),
            (deck_kinds::VOLUME_MUTE, "Mute Audio") => "Mute audio".into(),
            (deck_kinds::MIC_MUTE, "Mic Mute") => "Mic mute".into(),
            (deck_kinds::SHOW_DESKTOP, "Show Desktop") => "Show desktop".into(),
            (deck_kinds::SWITCH_WINDOW, "Switch Window") => "Switch window".into(),
            (deck_kinds::OPEN_URL, "Open Website") => "Open website".into(),
            (deck_kinds::TYPE_TEXT, "Type Text") => "Type text".into(),
            (deck_kinds::LAUNCH_APP, "Launch App") => "Launch app".into(),
            (deck_kinds::RUN_COMMAND, "Run Command") => "Run command".into(),
            _ => raw_label,
        };
        let icon = if deck_icons::ALL.contains(&self.icon.as_str()) {
            self.icon
        } else {
            deck_kinds::default_icon(&self.kind).into()
        };
        let color = if deck_colors::ALL.contains(&self.color.as_str()) {
            self.color
        } else {
            deck_kinds::default_color(&self.kind).into()
        };
        Some(DeckTile {
            id: self.id,
            label,
            icon,
            color,
            kind: self.kind,
            needs_commands: self.needs_commands,
            // 取不到的图片等于没有图片：显示图标。
            image: self.image.filter(|id| deck_image::is_valid_id(id)),
        })
    }
}

/// [`DeckLayout`] 中一页磁贴（`docs/dev/protocol/deck.md` §2.1）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckPage {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tiles: Vec<DeckTile>,
}

/// 绝不打印页名（协议 v0 §11）。
impl std::fmt::Debug for DeckPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeckPage")
            .field("id", &self.id)
            .field("tiles", &self.tiles.len())
            .finish_non_exhaustive()
    }
}

/// `deck.layout` 的消息体：PC 上配置的页与磁贴（`docs/dev/protocol/deck.md` §2.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckLayout {
    pub pages: Vec<DeckPage>,
}

impl DeckLayout {
    pub fn is_valid(&self) -> bool {
        if !(1..=deck::MAX_PAGES).contains(&self.pages.len()) {
            return false;
        }
        let mut page_ids = std::collections::BTreeSet::new();
        let mut tile_ids = std::collections::BTreeSet::new();
        for page in &self.pages {
            if !is_valid_deck_id(&page.id)
                || !is_valid_deck_label(&page.name)
                || page.tiles.len() > deck::MAX_TILES_PER_PAGE
                || !page_ids.insert(page.id.as_str())
            {
                return false;
            }
            for tile in &page.tiles {
                if !tile.is_valid() || !tile_ids.insert(tile.id.as_str()) {
                    return false;
                }
            }
        }
        true
    }

    pub fn sanitized(self) -> Option<Self> {
        let mut page_ids = std::collections::BTreeSet::new();
        let mut tile_ids = std::collections::BTreeSet::new();
        let mut pages = Vec::new();
        for page in self.pages {
            if pages.len() >= deck::MAX_PAGES {
                break;
            }
            if !is_valid_deck_id(&page.id) || !page_ids.insert(page.id.clone()) {
                continue;
            }
            let Some(name) = sanitize_deck_label(&page.name) else {
                continue;
            };
            let mut tiles = Vec::new();
            for tile in page.tiles {
                if tiles.len() >= deck::MAX_TILES_PER_PAGE {
                    break;
                }
                if let Some(clean) = tile.sanitized()
                    && tile_ids.insert(clean.id.clone())
                {
                    tiles.push(clean);
                }
            }
            pages.push(DeckPage {
                id: page.id,
                name,
                tiles,
            });
        }
        (!pages.is_empty()).then_some(DeckLayout { pages })
    }

    /// 在所有页中按 ID 查找磁贴。
    pub fn tile(&self, id: &str) -> Option<&DeckTile> {
        self.pages
            .iter()
            .flat_map(|p| p.tiles.iter())
            .find(|t| t.id == id)
    }

    /// 默认的单页 Deck 布局（`docs/dev/protocol/deck.md`）。
    pub fn default_layout() -> Self {
        let tile = |id: &str, kind: &str| DeckTile {
            id: id.into(),
            label: deck_kinds::default_label(kind).into(),
            icon: deck_kinds::default_icon(kind).into(),
            color: deck_kinds::default_color(kind).into(),
            kind: kind.into(),
            needs_commands: false,
            image: None,
        };
        DeckLayout {
            pages: vec![DeckPage {
                id: "main".into(),
                name: "Main".into(),
                tiles: vec![
                    tile("play_pause", deck_kinds::MEDIA_PLAY_PAUSE),
                    tile("prev_track", deck_kinds::MEDIA_PREVIOUS),
                    tile("next_track", deck_kinds::MEDIA_NEXT),
                    tile("vol_down", deck_kinds::VOLUME_DOWN),
                    tile("vol_up", deck_kinds::VOLUME_UP),
                    tile("vol_mute", deck_kinds::VOLUME_MUTE),
                    tile("mic_mute", deck_kinds::MIC_MUTE),
                    tile("show_desktop", deck_kinds::SHOW_DESKTOP),
                    tile("switch_window", deck_kinds::SWITCH_WINDOW),
                    tile("screenshot", deck_kinds::SCREENSHOT),
                    tile("lock_pc", deck_kinds::LOCK_PC),
                ],
            }],
        }
    }
}

impl Default for DeckLayout {
    fn default() -> Self {
        Self::default_layout()
    }
}

/// PC 上的一个活动音频输出端点（`docs/dev/protocol/deck.md` §2.2）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
}

/// 绝不把用户的音频设备名或系统 ID 打印到日志（协议 v0 §11）。
impl std::fmt::Debug for AudioOutputDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioOutputDevice")
            .field("is_default", &self.is_default)
            .finish_non_exhaustive()
    }
}

impl AudioOutputDevice {
    pub fn is_valid(&self) -> bool {
        let id = self.id.trim();
        let name = self.name.trim();
        !id.is_empty()
            && self.id.len() <= deck::MAX_DEVICE_ID_BYTES
            && !self.id.chars().any(char::is_control)
            && !name.is_empty()
            && self.name.len() <= deck::MAX_DEVICE_NAME_BYTES
            && !self.name.chars().any(char::is_control)
    }

    pub fn sanitized(self) -> Option<Self> {
        let id: String = self.id.chars().filter(|c| !c.is_control()).collect();
        let id = id.trim();
        if id.is_empty() || id.len() > deck::MAX_DEVICE_ID_BYTES {
            return None;
        }
        let name: String = self.name.chars().filter(|c| !c.is_control()).collect();
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let mut end = name.len().min(deck::MAX_DEVICE_NAME_BYTES);
        while end > 0 && !name.is_char_boundary(end) {
            end -= 1;
        }
        let name = name[..end].trim().to_owned();
        if name.is_empty() {
            return None;
        }
        Some(AudioOutputDevice {
            id: id.to_owned(),
            name,
            is_default: self.is_default,
        })
    }
}

/// `deck.state` 的消息体：反映在 Deck 磁贴上的 PC 实时状态（`docs/dev/protocol/deck.md` §2.2）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckState {
    #[serde(default)]
    pub playing: bool,
    #[serde(default)]
    pub volume: u8,
    #[serde(default)]
    pub muted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_muted: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_devices: Vec<AudioOutputDevice>,
    /// 处于开启状态的 `toggle` 磁贴，按 ID 列出（#640）。没有时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toggles_on: Vec<String>,
    /// PC 的 Wi-Fi 是否开启；没有 Wi-Fi 或无法得知时省略（#636）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wifi: Option<bool>,
    /// PC 的蓝牙是否开启；没有蓝牙或无法得知时省略（#636）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bluetooth: Option<bool>,
}

impl DeckState {
    pub fn is_valid(&self) -> bool {
        self.volume <= 100
            && self.output_devices.len() <= deck::MAX_OUTPUT_DEVICES
            && self.output_devices.iter().all(AudioOutputDevice::is_valid)
            && self.toggles_on.len() <= deck::MAX_TOGGLES_ON
            && self.toggles_on.iter().all(|id| is_valid_deck_id(id))
    }

    pub fn sanitized(mut self) -> Option<Self> {
        self.volume = self.volume.min(100);
        self.output_devices = self
            .output_devices
            .into_iter()
            .filter_map(AudioOutputDevice::sanitized)
            .take(deck::MAX_OUTPUT_DEVICES)
            .collect();
        self.toggles_on.retain(|id| is_valid_deck_id(id));
        self.toggles_on.truncate(deck::MAX_TOGGLES_ON);
        Some(self)
    }

    /// `toggle` 磁贴 `id` 是否开启。
    pub fn is_on(&self, id: &str) -> bool {
        self.toggles_on.iter().any(|t| t == id)
    }

    /// 默认音频输出设备的友好名称（有上报时）。
    pub fn default_output_name(&self) -> Option<&str> {
        self.output_devices
            .iter()
            .find(|d| d.is_default)
            .or_else(|| self.output_devices.first())
            .map(|d| d.name.as_str())
    }

    /// 若 `kind` 是实时磁贴，返回其简短的实时状态文本。
    pub fn tile_status(&self, kind: &str) -> Option<String> {
        match kind {
            deck_kinds::MEDIA_PLAY_PAUSE => Some(if self.playing {
                "Playing".into()
            } else {
                "Paused".into()
            }),
            deck_kinds::VOLUME_UP | deck_kinds::VOLUME_DOWN => Some(if self.muted {
                format!("Muted · {}%", self.volume)
            } else {
                format!("{}%", self.volume)
            }),
            deck_kinds::VOLUME_MUTE => Some(if self.muted {
                "Muted".into()
            } else {
                format!("{}%", self.volume)
            }),
            deck_kinds::MIC_MUTE => match self.mic_muted {
                Some(true) => Some("Muted".into()),
                Some(false) => Some("Live".into()),
                None => Some("No mic".into()),
            },
            _ => None,
        }
    }
}

/// Deck 磁贴图片（#490，`docs/dev/protocol/deck.md` §2.7）。
pub mod deck_image {
    /// 图片 ID：其 PNG 的 SHA-256 前 16 字节的小写十六进制。
    pub const ID_LEN: usize = 32;
    /// 一个磁贴图片的 PNG 大小上限。
    pub const MAX_BYTES: usize = 64 * 1024;
    /// 其宽高的上限。
    pub const MAX_SIDE: u32 = 256;

    pub fn is_valid_id(id: &str) -> bool {
        id.len() == ID_LEN && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    /// `png` 是否为磁贴可展示的 PNG：签名与头正确，
    /// 至多 [`MAX_BYTES`] 字节、宽高至多 [`MAX_SIDE`]。这里只读
    /// 头部；实际展示它的一方仍会谨慎解码。
    pub fn is_valid_png(png: &[u8]) -> bool {
        const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
        if png.len() > MAX_BYTES
            || png.len() < 24
            || !png.starts_with(SIGNATURE)
            || &png[12..16] != b"IHDR"
        {
            return false;
        }
        let side = |at: usize| u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]);
        (1..=MAX_SIDE).contains(&side(16)) && (1..=MAX_SIDE).contains(&side(20))
    }
}

/// `deck.image` 的消息体：向 PC 请求磁贴所指的图片（#490）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckImageGet {
    pub id: String,
}

impl DeckImageGet {
    pub fn is_valid(&self) -> bool {
        deck_image::is_valid_id(&self.id)
    }
}

/// `deck.image.data` 的消息体：磁贴的图片，PNG。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckImage {
    pub id: String,
    #[serde(with = "serde_bytes")]
    pub png: Vec<u8>,
}

/// 绝不打印图片。
impl std::fmt::Debug for DeckImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeckImage")
            .field("id", &self.id)
            .field("bytes", &self.png.len())
            .finish()
    }
}

/// `deck.press` 的消息体：请 PC 执行某个磁贴的动作（`docs/dev/protocol/deck.md` §2.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckPress {
    pub tile: String,
}

impl DeckPress {
    pub fn is_valid(&self) -> bool {
        is_valid_deck_id(&self.tile)
    }
}

/// `pc.audio.set` 的消息体：请 PC 修改主扬声器音量
/// （`0..=100`）、静音状态和/或默认输出设备
/// （`docs/dev/protocol/deck.md` §2.4）。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcAudioSet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    /// 要设为默认输出的 PC `output_devices` 中某项的 `id`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// 手机的实体音量键请求的是 `volume` 或 `muted`（#643）：
    /// PC 可以改为按自己的音量键，这样它的音量弹窗会显示。
    /// 此前版本的 PC 忽略它，直接设置音量。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keys: bool,
}

/// 绝不把输出设备的系统 ID 打印到日志（协议 v0 §11）。
impl std::fmt::Debug for PcAudioSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PcAudioSet")
            .field("volume", &self.volume)
            .field("muted", &self.muted)
            .field("output", &self.output.as_ref().map(|_| "…"))
            .field("keys", &self.keys)
            .finish()
    }
}

impl PcAudioSet {
    pub fn is_valid(&self) -> bool {
        let vol_ok = self.volume.is_none_or(|v| v <= 100 || v == 200 || v == 201);
        let phone_speaker = self.volume.is_some_and(|v| v == 200 || v == 201);
        // 手机扬声器的哨兵值是它自己的请求，
        // 而不是要与静音或输出变更组合的音量值。
        let phone_speaker_ok = !phone_speaker || (self.muted.is_none() && self.output.is_none());
        let output_ok = self.output.as_deref().is_none_or(|id| {
            !id.trim().is_empty()
                && id.len() <= deck::MAX_DEVICE_ID_BYTES
                && !id.chars().any(char::is_control)
        });
        (self.volume.is_some() || self.muted.is_some() || self.output.is_some())
            && vol_ok
            && phone_speaker_ok
            && output_ok
    }
}

/// `pc.radio.set` 的消息体：开关 PC 的 Wi-Fi 和/或蓝牙
/// （`docs/dev/protocol/deck.md` §2.6，#636）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcRadioSet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wifi: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bluetooth: Option<bool>,
}

impl PcRadioSet {
    pub fn is_valid(&self) -> bool {
        self.wifi.is_some() || self.bluetooth.is_some()
    }
}

// ---- 存储（docs/dev/protocol/storage.md） ----

pub mod storage {
    /// 由列出共享存储中的文件夹并读取文件的手机提供。
    pub const READ: &str = "storage.read";
    /// 由可创建文件夹、写入/上传文件、重命名与删除条目的手机提供。
    pub const WRITE: &str = "storage.write";
    /// 由在文件资源管理器中挂载手机存储的 PC 提供。
    pub const MOUNT: &str = "storage.mount";
    pub const SERVICE: &str = "storage";
    pub const OP_READ: &str = "read";
    pub const OP_WRITE: &str = "write";
    pub const VERSION: u32 = 1;
    /// 相对存储路径的最大 UTF-8 字节数。
    pub const MAX_PATH_BYTES: usize = 1024;
    /// `/` 分隔路径段的最大数量。
    pub const MAX_SEGMENTS: usize = 32;
    /// 单个条目名称的最大 UTF-8 字节数。
    pub const MAX_NAME_BYTES: usize = 255;
    /// 写入上传 ID 的最大字节数。
    pub const MAX_ID_BYTES: usize = 64;
}

/// `name` 是否为合法的单个存储条目名（`1..=255` UTF-8 字节，
/// 不是 `"."` 或 `".."`，不含 `/`、`\`、NUL 或控制字符）。
pub fn is_valid_storage_name(name: &str) -> bool {
    (1..=storage::MAX_NAME_BYTES).contains(&name.len())
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
}

/// `path` 是否为合法的非空相对存储路径（`"DCIM/Camera"`、
/// `"report.pdf"`）：`1..=32` 个 `/` 分隔的段，至多 1 024 字节，
/// 没有前导或尾随 `/`，没有 `.` 或 `..` 段，不含 `\` 或控制字符。
pub fn is_valid_storage_path(path: &str) -> bool {
    if path.is_empty()
        || path.len() > storage::MAX_PATH_BYTES
        || path.starts_with('/')
        || path.ends_with('/')
    {
        return false;
    }
    let mut count = 0usize;
    for seg in path.split('/') {
        count += 1;
        if count > storage::MAX_SEGMENTS || !is_valid_storage_name(seg) {
            return false;
        }
    }
    count >= 1
}

/// `path` 是否为合法的存储目录路径（`""` 表示共享根目录，
/// 或一个合法相对路径）。
pub fn is_valid_storage_dir_path(path: &str) -> bool {
    path.is_empty() || is_valid_storage_path(path)
}

/// `id` 是否为合法的上传 ID（`1..=64` 个可打印 ASCII 字符，
/// 不含 `/` 或 `\`）。
pub fn is_valid_storage_id(id: &str) -> bool {
    (1..=storage::MAX_ID_BYTES).contains(&id.len())
        && id
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && b != b'/' && b != b'\\')
}

/// `storage.list` 的消息体（`docs/dev/protocol/storage.md` §3.1）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageList {
    pub path: String,
    /// 要跳过的条目数，用于条目不在一页应答内的文件夹的下一页。
    /// 分页之前的设备不发它（视为 0），这些设备此时
    /// 和以前一样只拿到第一页。
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub offset: u64,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

impl std::fmt::Debug for StorageList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageList").finish_non_exhaustive()
    }
}

impl StorageList {
    pub fn is_valid(&self) -> bool {
        is_valid_storage_dir_path(&self.path)
    }
}

/// `storage.entries` 中的一个目录条目（`docs/dev/protocol/storage.md` §3）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageEntry {
    pub name: String,
    pub size: u64,
    /// 最后修改时间，Unix 毫秒。
    pub modified: i64,
    pub is_dir: bool,
}

/// 绝不把条目名打印到日志（协议 v0 §11）。
impl std::fmt::Debug for StorageEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageEntry")
            .field("size", &self.size)
            .field("modified", &self.modified)
            .field("is_dir", &self.is_dir)
            .finish_non_exhaustive()
    }
}

impl StorageEntry {
    pub fn is_valid(&self) -> bool {
        is_valid_storage_name(&self.name) && self.modified >= 0
    }

    pub fn sanitized(mut self) -> Option<Self> {
        if !is_valid_storage_name(&self.name) {
            return None;
        }
        self.modified = self.modified.max(0);
        if self.is_dir {
            self.size = 0;
        }
        Some(self)
    }
}

/// `storage.entries` 的消息体：所列文件夹的直接子项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageEntries {
    #[serde(default)]
    pub entries: Vec<StorageEntry>,
    /// 后面还有更多条目：把 `offset` 设为越过这些条目的位置再请求。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

/// `storage/read` 流上 `storage.read` 的消息体（`docs/dev/protocol/storage.md` §4.1）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageRead {
    pub path: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

impl std::fmt::Debug for StorageRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageRead")
            .field("offset", &self.offset)
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

impl StorageRead {
    pub fn is_valid(&self) -> bool {
        is_valid_storage_path(&self.path)
    }
}

/// `storage.read.meta` 的消息体：在 `storage/read` 流上原始文件字节之前发送。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageReadMeta {
    pub size: u64,
    pub modified: i64,
    pub length: u64,
}

/// `storage/write` 流上 `storage.write` 的消息体（`docs/dev/protocol/storage.md` §4.2）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageWriteOffer {
    pub id: String,
    pub path: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

impl std::fmt::Debug for StorageWriteOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageWriteOffer")
            .field("id", &self.id)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl StorageWriteOffer {
    pub fn is_valid(&self) -> bool {
        is_valid_storage_id(&self.id)
            && is_valid_storage_path(&self.path)
            && self.modified.is_none_or(|m| m >= 0)
            && self.blake3.as_deref().is_none_or(is_valid_blake3_hex)
    }
}

/// `storage.write.accept` 的消息体：手机为此上传已有多少字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageWriteAccept {
    pub have: u64,
}

/// `storage.write.done` 的消息体：手机在提交完上传文件后发送。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageWriteDone {
    pub size: u64,
    pub modified: i64,
    /// `modified` 是文件现在的日期，即 `storage.list` 显示的那个。
    /// 0.1.6 之前的对端不发送它，并以被询问的日期作答。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub actual: bool,
}

/// `storage.mkdir` 的消息体（`docs/dev/protocol/storage.md` §3.2）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageMkdir {
    pub path: String,
}

impl std::fmt::Debug for StorageMkdir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageMkdir").finish_non_exhaustive()
    }
}

impl StorageMkdir {
    pub fn is_valid(&self) -> bool {
        is_valid_storage_path(&self.path)
    }
}

/// `storage.rename` 的消息体（`docs/dev/protocol/storage.md` §3.3）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageRename {
    pub from: String,
    pub to: String,
    /// 替换 `to` 处已有的文件，如同磁盘上的重命名（安全保存的
    /// 最后一步）。没有它时，`to` 处有文件会拒绝重命名。若 `to`
    /// 处是文件夹则总是拒绝。此前版本的设备忽略它并拒绝。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replace: bool,
}

impl std::fmt::Debug for StorageRename {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageRename").finish_non_exhaustive()
    }
}

impl StorageRename {
    pub fn is_valid(&self) -> bool {
        is_valid_storage_path(&self.from) && is_valid_storage_path(&self.to) && self.from != self.to
    }
}

/// `storage.delete` 的消息体（`docs/dev/protocol/storage.md` §3.4）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageDelete {
    pub path: String,
    #[serde(default)]
    pub confirmed: bool,
}

impl std::fmt::Debug for StorageDelete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageDelete")
            .field("confirmed", &self.confirmed)
            .finish_non_exhaustive()
    }
}

impl StorageDelete {
    pub fn is_valid(&self) -> bool {
        is_valid_storage_path(&self.path)
    }
}

/// `storage.changed` 的消息体（`docs/dev/protocol/storage.md` §3.5）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageChanged {
    pub path: String,
}

impl std::fmt::Debug for StorageChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageChanged").finish_non_exhaustive()
    }
}

impl StorageChanged {
    pub fn is_valid(&self) -> bool {
        is_valid_storage_dir_path(&self.path)
    }
}

// ---- 问题报告（docs/dev/protocol/diag.md） ----

pub mod diag {
    /// 由会应答 `diag.ask` 的设备提供。
    pub const REPORT: &str = "diag.report";
    /// 一条 `diag.log` 中日志文本的最大字节数。
    pub const MAX_LOG_BYTES: usize = 24 * 1024;
    /// 一条 `diag.log` 中日志行的最大数量。
    pub const MAX_LOG_LINES: usize = 400;
    /// 一个 part 中检查项、事实或硬件行的最大数量。
    pub const MAX_ITEMS: usize = 32;
    /// 一个 part 中功能健康记录的最大天数。
    pub const MAX_DAYS: usize = 14;
    /// 一个 part 中崩溃记录的最大数量。
    pub const MAX_CRASHES: usize = 5;
    /// 一个 part 中单个文本值的最长长度。
    pub const MAX_TEXT: usize = 200;
    /// 由会应答链路测试流（`sink` 与
    /// `source`，docs/dev/protocol/diag.md §4）的设备提供。
    pub const LINK_TEST: &str = "diag.link";
    /// 链路测试的流服务。
    pub const SERVICE: &str = "diag";
    /// 发起方发送，接收方读取并丢弃到达的数据，然后
    /// 报告接收了多少（`diag.link.done`）。
    pub const OP_SINK: &str = "sink";
    /// 由接收方发送，发起方读取并丢弃。
    pub const OP_SOURCE: &str = "source";
    pub const VERSION: u32 = 1;
    /// 链路测试流最长发送时间。
    pub const LINK_TEST_MAX_MS: u32 = 5_000;
    /// 链路测试流承载的最大字节数，这样一条快速链路
    /// 只被填满一小会儿。
    pub const LINK_TEST_MAX_BYTES: u64 = 128 * 1024 * 1024;
    /// 流重置码：某一方停止读取了链路测试流（它的时间
    /// 到了，或发送方超过了字节上限）。
    pub const LINK_TEST_STOPPED: u32 = 15;
}

/// `diag.link.ask` 的消息体，即链路测试流头部之后的第一帧：
/// 发送方要发送多久，毫秒（至多
/// [`diag::LINK_TEST_MAX_MS`]）。接收方在任何数据流动之前
/// 回答 `ok`，或一个错误（与该设备的测试正在进行时为 `BUSY`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkTestAsk {
    pub ms: u32,
}

impl LinkTestAsk {
    pub fn is_valid(&self) -> bool {
        self.ms > 0 && self.ms <= diag::LINK_TEST_MAX_MS
    }
}

/// `diag.link.done` 的消息体，即 `sink` 流的最后一帧：到达了
/// 多少字节。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkTestDone {
    pub bytes: u64,
}

/// `diag.ask` 的消息体：一台已配对设备正在生成问题报告，并请求
/// 本设备的 part。`log` 还请求最近的活动日志，
/// 这需要本设备的用户同意。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagAsk {
    #[serde(default)]
    pub log: bool,
    #[serde(default)]
    pub just_now: bool,
    /// 回显为 `diag.log` 的 `ask`，这样没人请求的日志会被丢弃。
    #[serde(default)]
    pub nonce: u64,
}

/// 设备在报告中对自己做的说明：版本与硬件，
/// 绝不含姓名。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagFacts {
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub install: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub hardware: Vec<String>,
    /// `[name, value]`，取自固定列表。
    #[serde(default)]
    pub extra: Vec<(String, String)>,
}

/// 一天的功能健康记录：功能，然后是结果码与计数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagDay {
    pub day: String,
    pub counts: Vec<(String, Vec<(String, u32)>)>,
}

/// 一次崩溃：SgLink 代码中的位置、类型，绝不含取值。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagCrash {
    pub sig: String,
    pub kind: String,
    pub location: String,
    pub message: String,
    pub version: String,
    pub at: u64,
    /// `location`，带行号（0.1.7 的手机）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<String>,
    /// 根因在任意代码中的顶部帧，带行号（0.1.7 的手机）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// 版本 code（0.1.7 的手机）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<u64>,
    /// 手机内存耗尽时的样子：以 MB 为单位的尺寸和
    /// 计数，绝不含内容（0.1.7 的手机）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
}

/// `diag.ask` 所请求的日志最终如何了。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagLogState {
    /// 未被请求。
    #[default]
    NotAsked,
    /// 正在询问用户；`diag.log` 随后带着答案到来。
    Asking,
    /// 最近刚问过；不再询问。
    Busy,
    /// 来自更新设备的状态。
    #[serde(other)]
    Unknown,
}

/// 对 `diag.ask` 的应答。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagPart {
    pub facts: DiagFacts,
    /// `[check, outcome]`。
    #[serde(default)]
    pub checks: Vec<(String, String)>,
    #[serde(default)]
    pub health: Vec<DiagDay>,
    #[serde(default)]
    pub crashes: Vec<DiagCrash>,
    #[serde(default)]
    pub log: DiagLogState,
}

impl DiagPart {
    /// 在 [`diag`] 的限制内，不管发送方放进去什么。
    pub fn sanitized(mut self) -> DiagPart {
        let cut = |s: &mut String| {
            if let Some((at, _)) = s.char_indices().nth(diag::MAX_TEXT) {
                s.truncate(at);
            }
        };
        let f = &mut self.facts;
        for s in [
            &mut f.app_version,
            &mut f.channel,
            &mut f.install,
            &mut f.os,
            &mut f.arch,
        ] {
            cut(s);
        }
        f.hardware.truncate(diag::MAX_ITEMS);
        f.hardware.iter_mut().for_each(cut);
        f.extra.truncate(diag::MAX_ITEMS);
        self.checks.truncate(diag::MAX_ITEMS);
        for (name, value) in f.extra.iter_mut().chain(self.checks.iter_mut()) {
            cut(name);
            cut(value);
        }
        self.health.truncate(diag::MAX_DAYS);
        for day in &mut self.health {
            cut(&mut day.day);
            day.counts.truncate(diag::MAX_ITEMS);
            for (feature, codes) in &mut day.counts {
                cut(feature);
                codes.truncate(diag::MAX_ITEMS);
                codes.iter_mut().for_each(|(code, _)| cut(code));
            }
        }
        self.crashes.truncate(diag::MAX_CRASHES);
        for c in &mut self.crashes {
            for s in [
                &mut c.sig,
                &mut c.kind,
                &mut c.location,
                &mut c.message,
                &mut c.version,
            ] {
                cut(s);
            }
            for s in [&mut c.frames, &mut c.cause, &mut c.memory]
                .into_iter()
                .flatten()
            {
                cut(s);
            }
        }
        self
    }
}

/// `diag.log` 的消息体：对请求了日志的 `diag.ask` 的应答，
/// 在本设备用户回答之后发出。`ask` 是该请求的 `nonce`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagLog {
    pub ask: u64,
    /// 用户拒绝了（或未及时回答）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub declined: bool,
    #[serde(default)]
    pub lines: Vec<String>,
}

impl DiagLog {
    /// 至多 [`diag::MAX_LOG_LINES`] 行且 [`diag::MAX_LOG_BYTES`] 字节，
    /// 保留最新的，每行一条。
    pub fn sanitized(mut self) -> DiagLog {
        let skip = self.lines.len().saturating_sub(diag::MAX_LOG_LINES);
        self.lines.drain(..skip);
        let mut total = 0;
        let mut keep = Vec::new();
        for line in self.lines.into_iter().rev() {
            let line = line.replace(['\r', '\n'], " ");
            total += line.len() + 1;
            if total > diag::MAX_LOG_BYTES {
                break;
            }
            keep.push(line);
        }
        keep.reverse();
        self.lines = keep;
        self
    }
}

// ---- 用手机解锁 PC（docs/dev/protocol/unlock.md） ----

pub mod unlock {
    /// 由能把 PC 的密钥藏在强生物识别后面的手机提供。
    pub const CAP_KEY: &str = "unlock.key";
    /// 由能用手机解锁其锁定会话的 PC 提供。
    pub const CAP_PC: &str = "unlock.pc";
    pub const CAP_FROM_PHONE: &str = "unlock.pc.from-phone";
    /// 两端的每设备开关，默认关闭。
    pub const TOGGLE: &str = "unlock";
    /// 密钥 `K` 的字节数。
    pub const KEY_LEN: usize = 32;
    /// 请求 ID 的字节数。
    pub const REQUEST_LEN: usize = 16;
    /// 接受的最大包装密钥（32 字节的 AES-GCM 加上 IV 和 tag 轻松
    /// 放得下；还给格式字节留了空间）。
    pub const MAX_WRAPPED: usize = 256;
    /// 手机上显示的最长 PC 名或用户名，UTF-8 字节。
    pub const MAX_NAME: usize = 128;
    /// 最长的 Windows 安全标识符（`S-1-5-21-…`）。
    pub const MAX_USER: usize = 184;
    /// `unlock.request` 的错误码：手机不把这条连接视为
    /// 本地连接，因此不会经它解锁。这不是拒绝：PC 不计数。
    /// 0.1.7 之前的手机改为发送 `DENIED`。
    pub const ERR_AWAY: &str = "UNLOCK_AWAY";
    /// `unlock.request` 的错误码：在来自此 PC 的未确认提示太多之后，
    /// 手机暂停向机主询问一段时间。不计入 PC
    /// （PC 已经计入那些提示了）。0.1.7 之前的手机改为
    /// 发送 `DENIED`。
    pub const ERR_RESTING: &str = "UNLOCK_RESTING";
    /// `unlock.request` 的错误码：提示在机主回答前就关闭了
    /// （手机系统取消了它，或它的屏幕消失了）。这不是
    /// 拒绝：两端都不计数。0.1.7 之前的手机改为发送 `DENIED`。
    pub const ERR_DISMISSED: &str = "UNLOCK_DISMISSED";

    // PC 在拒绝 `unlock.from-phone` 时随 `DENIED` 发送的消息，
    // 让 0.1.7 起的手机能说明原因。更早的手机对任何 `DENIED`
    // 都显示它们唯一的那段文本；更早的 PC 发送另一条消息。

    /// 此 PC 上对此手机的解锁功能已关闭。
    pub const FROM_PHONE_OFF: &str = "from-phone: off";
    /// PC 不把该连接视为本地连接。
    pub const FROM_PHONE_AWAY: &str = "from-phone: away";
    /// PC 的会话未锁定。
    pub const FROM_PHONE_NOT_LOCKED: &str = "from-phone: not locked";
    /// 自 SgLink 在 PC 上启动以来，没有人输入过密码。
    pub const FROM_PHONE_PASSWORD_FIRST: &str = "from-phone: password first";
    /// 已登录用户未设置用此手机解锁。
    pub const FROM_PHONE_NOT_ENROLLED: &str = "from-phone: not enrolled";
    /// PC 目前无法用手机解锁（其解锁服务未
    /// 运行，或无法判断哪个会话是它自己的）。
    pub const FROM_PHONE_NOT_READY: &str = "from-phone: not ready";
    /// 来自手机的请求已经在锁屏上等待。
    pub const FROM_PHONE_BUSY: &str = "from-phone: busy";

    pub(crate) fn name_ok(s: &str) -> bool {
        !s.is_empty() && s.len() <= MAX_NAME && !s.chars().any(char::is_control)
    }

    pub(crate) fn user_ok(s: &str) -> bool {
        !s.is_empty()
            && s.len() <= MAX_USER
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }

    /// `s` 是否像 Windows 安全标识符。
    pub fn user_ok_pub(s: &str) -> bool {
        user_ok(s)
    }
}

/// `unlock.enroll`（PC → 手机）：把 `key` 为此 PC 和 Windows 用户
/// 包在手机机主的生物识别之后。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockEnroll {
    pub pc_name: String,
    pub user_name: String,
    /// Windows 用户的安全标识符。
    pub user: String,
    #[serde(with = "serde_bytes")]
    pub key: Vec<u8>,
}

impl UnlockEnroll {
    pub fn is_valid(&self) -> bool {
        unlock::name_ok(&self.pc_name)
            && unlock::name_ok(&self.user_name)
            && unlock::user_ok(&self.user)
            && self.key.len() == unlock::KEY_LEN
    }
}

/// 绝不打印密钥。
impl std::fmt::Debug for UnlockEnroll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnlockEnroll")
            .field("pc_name", &self.pc_name)
            .field("user_name", &self.user_name)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// `unlock.wrapped`（手机 → PC，对 `unlock.enroll` 的应答）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockWrapped {
    #[serde(with = "serde_bytes")]
    pub wrapped: Vec<u8>,
}

impl UnlockWrapped {
    pub fn is_valid(&self) -> bool {
        !self.wrapped.is_empty() && self.wrapped.len() <= unlock::MAX_WRAPPED
    }
}

impl std::fmt::Debug for UnlockWrapped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "UnlockWrapped({} bytes)", self.wrapped.len())
    }
}

/// `unlock.request`（PC → 手机）：锁定的 PC 前有人请求解锁。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockRequest {
    #[serde(with = "serde_bytes")]
    pub request: Vec<u8>,
    pub pc_name: String,
    pub user_name: String,
    pub user: String,
    #[serde(with = "serde_bytes")]
    pub wrapped: Vec<u8>,
}

impl UnlockRequest {
    pub fn is_valid(&self) -> bool {
        self.request.len() == unlock::REQUEST_LEN
            && unlock::name_ok(&self.pc_name)
            && unlock::name_ok(&self.user_name)
            && unlock::user_ok(&self.user)
            && !self.wrapped.is_empty()
            && self.wrapped.len() <= unlock::MAX_WRAPPED
    }
}

impl std::fmt::Debug for UnlockRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnlockRequest")
            .field("pc_name", &self.pc_name)
            .field("user_name", &self.user_name)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// `unlock.release`（手机 → PC，对 `unlock.request` 的应答）：
/// 机主生物识别通过后的解包密钥。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockRelease {
    #[serde(with = "serde_bytes")]
    pub request: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub key: Vec<u8>,
}

impl UnlockRelease {
    pub fn is_valid(&self) -> bool {
        self.request.len() == unlock::REQUEST_LEN && self.key.len() == unlock::KEY_LEN
    }
}

impl std::fmt::Debug for UnlockRelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UnlockRelease")
    }
}

/// `unlock.forget`（双向）：丢弃为此对保留的内容，或只丢弃
/// `user` 的。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockForget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

// ---- Linux 会话解锁（docs/dev/protocol/linux-unlock.md） ----

pub mod linux_unlock {
    pub const CAP_PC: &str = "unlock.linux.pc";
    pub const CAP_KEY: &str = "unlock.linux.key";
    pub const DOMAIN: &[u8] = b"sglink/linux-unlock/v1\0";
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxUnlockEnroll {
    pub pc: DeviceId,
    pub phone: DeviceId,
    pub uid: u32,
    pub user_name: String,
}

impl std::fmt::Debug for LinuxUnlockEnroll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinuxUnlockEnroll").finish_non_exhaustive()
    }
}

impl LinuxUnlockEnroll {
    pub fn is_valid(&self) -> bool {
        self.uid != 0 && unlock::name_ok(&self.user_name) && !self.user_name.trim().is_empty()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxUnlockEnrolled {
    #[serde(with = "serde_bytes")]
    pub public_key: Vec<u8>,
}

impl std::fmt::Debug for LinuxUnlockEnrolled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinuxUnlockEnrolled")
            .finish_non_exhaustive()
    }
}

impl LinuxUnlockEnrolled {
    /// 规范化的未压缩 P-256 点编码。
    pub fn is_valid(&self) -> bool {
        self.public_key.len() == 65 && self.public_key[0] == 0x04
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxUnlockChallenge {
    pub pc: DeviceId,
    pub phone: DeviceId,
    pub uid: u32,
    #[serde(with = "serde_bytes")]
    pub nonce: [u8; 32],
}

impl LinuxUnlockChallenge {
    /// P-256/SHA-256 的规范 transcript，与 CBOR 信封无关。
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(linux_unlock::DOMAIN.len() + 100);
        bytes.extend_from_slice(linux_unlock::DOMAIN);
        bytes.extend_from_slice(self.pc.as_bytes());
        bytes.extend_from_slice(self.phone.as_bytes());
        bytes.extend_from_slice(&self.uid.to_be_bytes());
        bytes.extend_from_slice(&self.nonce);
        bytes
    }
}

impl std::fmt::Debug for LinuxUnlockChallenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinuxUnlockChallenge")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxUnlockSigned {
    #[serde(with = "serde_bytes")]
    pub signature: Vec<u8>,
}

impl std::fmt::Debug for LinuxUnlockSigned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinuxUnlockSigned").finish_non_exhaustive()
    }
}

impl LinuxUnlockSigned {
    /// 两个 P-256 整数的 DER SEQUENCE 的大小和标签。
    /// PAM 校验器检查 DER 内容以及签名本身。
    pub fn is_valid(&self) -> bool {
        (8..=72).contains(&self.signature.len()) && self.signature[0] == 0x30
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxUnlockForget {
    User { uid: u32 },
    All,
}

/// 邻近感知（#862，docs/dev/protocol/proximity.md）：手机依据 PC 的
/// 信标或网络路径判断自己是否在 PC 附近，在离开时暂存
/// 通知并拒绝可信操作，并把结论告知
/// PC。绝不发送原始读数，除了 PC 校准时的
/// 粗粒度读数。
pub mod proximity {
    /// 双向：理解 `proximity.state`、`proximity.watch` 和 `pc.beacon_state`。
    pub const CAP: &str = "proximity";
    /// 手机：依据其 PC 的信标判断远近，因此 PC 在手机需要时
    /// 为其广播（见 `beacon.rs`）。
    pub const BEACON: &str = "beacon.proximity";
    /// 双向：信标以轮换的 128 位服务 UUID 承载
    /// （macOS 的 PC 无法在广播里放厂商数据）。声明了它的手机
    /// 能识别这种形式；声明了它的 PC 会广播它。
    pub const BEACON_UUID: &str = "beacon.uuid";

    /// 手机 → PC，单向：手机对此 PC 的结论。
    pub const STATE: &str = "proximity.state";
    /// PC → 手机，单向：即使两个门控都关闭，PC 也希望被判断的内容。
    pub const WATCH: &str = "proximity.watch";
    /// PC → 手机，单向：PC 能否广播它的信标。
    pub const BEACON_STATE: &str = "pc.beacon_state";
    /// PC → 手机，单向，消息体 `{}`：用户在 PC 上要求修改手机为它设的
    /// 限制，因此手机提供针对该 PC 的设置。
    /// 仅发给声明了 [`ASK_CAP`] 的手机。
    pub const ASK: &str = "proximity.ask";
    /// 手机：处理 `proximity.ask`。
    pub const ASK_CAP: &str = "proximity.ask";

    /// 因手机不在 PC 附近而被拒绝的请求上的错误码。
    pub const PHONE_AWAY: &str = "PHONE_AWAY";
    /// `mirror.notice` 码：手机因离开而结束镜像。
    pub const NOTICE_PHONE_AWAY: &str = "phone_away";

    pub const NEAR: &str = "near";
    pub const AWAY: &str = "away";
    pub const UNKNOWN: &str = "unknown";

    pub const LEVEL_ROOM: &str = "room";
    pub const LEVEL_NETWORK: &str = "network";
    pub const LEVEL_DESK: &str = "desk";

    pub const REASON_USB: &str = "usb";
    pub const REASON_BLE: &str = "ble";
    pub const REASON_NETWORK: &str = "network";
    pub const REASON_RELAY: &str = "relay";
    pub const REASON_NOT_HEARD: &str = "not_heard";
    pub const REASON_FAR: &str = "far";
    pub const REASON_BT_OFF: &str = "bt_off";
    pub const REASON_NO_PERMISSION: &str = "no_permission";
    pub const REASON_PC_NO_BEACON: &str = "pc_no_beacon";
    pub const REASON_OVERRIDE: &str = "override";

    pub const BEACON_READY: &str = "ready";
    pub const BEACON_BROADCASTING: &str = "broadcasting";
    pub const BEACON_NO_ADAPTER: &str = "no_adapter";
    pub const BEACON_BT_OFF: &str = "bt_off";
    pub const BEACON_CANT_ADVERTISE: &str = "cant_advertise";

    /// 进行校准的 PC 看到的粗粒度读数，最强/最弱不超过这个范围。
    pub const RSSI_RANGE: std::ops::RangeInclusive<i16> = -127..=20;

    /// `word` 是否为短的小写 token（`a-z`、`_`），这里每个
    /// 值都是如此。未知的保持原样，留待更新的对端处理。
    pub(crate) fn is_token(word: &str) -> bool {
        (1..=24).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    }
}

/// 手机在远离 PC 时限制的内容（`proximity.state`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProximityGates {
    /// “离开时隐藏通知”。
    #[serde(default)]
    pub notify: bool,
    /// “仅在附近时允许镜像与控制”。
    #[serde(default)]
    pub control: bool,
    /// “仅在附近时同步剪贴板”：自动同步双向暂停。
    #[serde(default)]
    pub clipboard: bool,
}

/// `proximity.state` 的消息体（手机 → PC，会话开始时以及每次变化时）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProximityState {
    /// `near`、`away` 或 `unknown`（`proximity::NEAR`……）。
    pub state: String,
    /// 原因（`proximity::REASON_*`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 远近如何计数（`proximity::LEVEL_*`）。
    pub level: String,
    #[serde(default)]
    pub gates: ProximityGates,
    /// 手机对信标的平滑读数，仅在 PC 校准
    /// （`proximity.watch { calibrate }`）时携带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rssi_dbm: Option<i16>,
}

impl ProximityState {
    pub fn is_valid(&self) -> bool {
        proximity::is_token(&self.state)
            && proximity::is_token(&self.level)
            && self.reason.as_deref().is_none_or(proximity::is_token)
            && self
                .rssi_dbm
                .is_none_or(|r| proximity::RSSI_RANGE.contains(&r))
    }

    /// 手机是否算作在此 PC 附近。其它任何值，
    /// 包括来自更新手机的未知状态，都不算附近。
    pub fn is_near(&self) -> bool {
        self.state == proximity::NEAR
    }
}

/// `proximity.watch` 的消息体（PC → 手机）：即使手机的两个门控
/// 都关闭，也请它判断远近。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProximityWatch {
    /// PC 有“当手机离开时”或“当手机回来时”的规则。
    #[serde(default)]
    pub walk_away: bool,
    /// PC 在其“设置”打开时显示手机的读数。
    #[serde(default)]
    pub calibrate: bool,
}

/// `pc.beacon_state` 的消息体（PC → 手机，会话开始时以及变化时）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcBeaconState {
    /// `proximity::BEACON_*`。
    pub state: String,
}

impl PcBeaconState {
    pub fn is_valid(&self) -> bool {
        proximity::is_token(&self.state)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_permission_ask_names_power_a_permission_or_a_switch() {
        for ok in [
            "power",
            "permission:contacts",
            "permission:notification_access",
            "allow:storage",
            "allow:clipboard_receive",
        ] {
            assert!(PermAsk { what: ok.into() }.is_valid(), "{ok:?}");
        }
        for bad in [
            "",
            "Power",
            "permission:",
            "allow:",
            "allow:Storage",
            "allow:a b",
            "open:x",
            "allow:../x",
            &format!("allow:{}", "x".repeat(64)),
        ] {
            assert!(!PermAsk { what: bad.into() }.is_valid(), "{bad:?}");
        }
    }

    #[test]
    fn a_hello_update_without_allows_still_reads_and_old_readers_skip_it() {
        // 来自 0.1.6 的应用：没有 `allows`。
        let old = HelloUpdate {
            power: Some(PowerLevel::Assist),
            ..Default::default()
        };
        let env = Envelope::new(types::HELLO_UPDATE, &old).unwrap();
        let back: HelloUpdate = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.allows, None);
        // 来自 0.1.7 的应用，读方只认识旧字段。
        #[derive(serde::Deserialize)]
        struct OldUpdate {
            #[serde(default)]
            power: Option<PowerLevel>,
        }
        let new = HelloUpdate {
            allows: Some(vec!["storage".into()]),
            ..Default::default()
        };
        let env = Envelope::new(types::HELLO_UPDATE, &new).unwrap();
        let read: OldUpdate = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(read.power, None);
        let back: HelloUpdate = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.allows.as_deref(), Some(&["storage".to_owned()][..]));
    }

    #[test]
    fn chat_notes_have_a_plain_id_and_some_text() {
        assert!(
            ChatMessage {
                id: "3f9a-01".into(),
                text: "on my way".into()
            }
            .is_valid()
        );
        for id in ["", "../x", "a b", "émoji", &"x".repeat(65)] {
            assert!(
                !ChatMessage {
                    id: id.into(),
                    text: "hi".into()
                }
                .is_valid(),
                "{id:?}"
            );
        }
        assert!(
            !ChatMessage {
                id: "a".into(),
                text: "   ".into()
            }
            .is_valid()
        );
        assert!(
            !ChatEdit {
                id: "a".into(),
                text: "x".repeat(chat::TEXT_CHARS + 1)
            }
            .is_valid()
        );
        assert!(
            ChatEdit {
                id: "a".into(),
                text: "é".repeat(chat::TEXT_CHARS)
            }
            .is_valid()
        );
        assert!(
            ChatDelete { id: "a".into() }.is_valid()
                && !ChatDelete { id: String::new() }.is_valid()
        );
    }

    #[test]
    fn proximity_messages_round_trip_and_older_bodies_still_read() {
        let state = ProximityState {
            state: proximity::AWAY.into(),
            reason: Some(proximity::REASON_NOT_HEARD.into()),
            level: proximity::LEVEL_ROOM.into(),
            gates: ProximityGates {
                notify: true,
                control: false,
                clipboard: true,
            },
            rssi_dbm: None,
        };
        assert!(state.is_valid());
        assert!(!state.is_near());
        let env = crate::Envelope::new(proximity::STATE, &state).unwrap();
        let back: ProximityState = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(back, state);

        // 缺少可选部分的 body（来自只认识其中一部分的手机的门控）
        // 会按全部关闭读取。
        #[derive(Serialize)]
        struct Bare<'a> {
            state: &'a str,
            level: &'a str,
        }
        let env = crate::Envelope::new(
            proximity::STATE,
            &Bare {
                state: "near",
                level: "network",
            },
        )
        .unwrap();
        let bare: ProximityState = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert!(bare.is_near());
        assert_eq!(bare.gates, ProximityGates::default());
        assert_eq!(bare.reason, None);

        // 更新手机的状态会被保留，但永远不算附近。
        let newer = ProximityState {
            state: "nearish".into(),
            ..bare.clone()
        };
        assert!(newer.is_valid());
        assert!(!newer.is_near());

        for bad in [
            ProximityState {
                state: String::new(),
                ..bare.clone()
            },
            ProximityState {
                state: "NEAR".into(),
                ..bare.clone()
            },
            ProximityState {
                level: "x".repeat(25),
                ..bare.clone()
            },
            ProximityState {
                reason: Some("bt off".into()),
                ..bare.clone()
            },
            ProximityState {
                rssi_dbm: Some(-200),
                ..bare.clone()
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }

        let watch = ProximityWatch {
            walk_away: true,
            calibrate: false,
        };
        let env = crate::Envelope::new(proximity::WATCH, &watch).unwrap();
        assert_eq!(
            crate::Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<ProximityWatch>()
                .unwrap(),
            watch
        );
        let beacon = PcBeaconState {
            state: proximity::BEACON_BT_OFF.into(),
        };
        assert!(beacon.is_valid());
        assert!(
            !PcBeaconState {
                state: "Bluetooth off".into()
            }
            .is_valid()
        );
        assert_eq!(
            proximity::PHONE_AWAY.parse::<ErrorCode>().unwrap(),
            ErrorCode::Other(proximity::PHONE_AWAY.into())
        );
        assert!(
            MirrorNotice {
                session: 0,
                code: proximity::NOTICE_PHONE_AWAY.into()
            }
            .is_valid()
        );
    }

    #[test]
    fn a_hidden_app_list_keeps_names_a_notification_can_have() {
        let hide = NotifyHide {
            apps: vec![
                "com.whatsapp".into(),
                "com.whatsapp".into(),
                String::new(),
                "bad
name"
                    .into(),
                "x".repeat(257),
                "org.telegram.messenger".into(),
            ],
        };
        assert_eq!(
            hide.sanitized().into_iter().collect::<Vec<_>>(),
            ["com.whatsapp", "org.telegram.messenger"]
        );
        let many = NotifyHide {
            apps: (0..2000).map(|i| format!("app.{i}")).collect(),
        };
        assert_eq!(many.sanitized().len(), notify_limits::HIDDEN_APPS);
    }

    #[test]
    fn marking_read_names_a_conversation_by_its_number_alone() {
        let mark = |thread: &str| SmsMarkRead {
            thread: thread.into(),
        };
        assert!(mark("128").is_valid());
        assert!(mark("123456789012345678").is_valid());
        for bad in [
            "",
            "12a",
            "-1",
            "1 OR 1=1",
            "1;reboot",
            "1234567890123456789",
            "١٢٣",
        ] {
            assert!(!mark(bad).is_valid(), "{bad:?}");
        }
    }

    #[test]
    fn marking_unread_and_deleting_name_numbers_alone() {
        let unread = |thread: &str, message: Option<&str>| SmsMarkUnread {
            thread: thread.into(),
            message: message.map(Into::into),
        };
        assert!(unread("128", None).is_valid());
        assert!(unread("128", Some("sms:77")).is_valid());
        assert!(unread("128", Some("mms:77")).is_valid());
        for bad in [
            "",
            "77",
            "7 OR 1=1",
            "mms:",
            "mms:x",
            "sms:7 OR 1=1",
            "-1",
            "sms:7;reboot",
            "mms:1234567890123456789",
            "mms:mms:7",
        ] {
            assert!(!unread("128", Some(bad)).is_valid(), "{bad:?}");
        }
        assert!(!unread("1 OR 1=1", None).is_valid());

        let delete = |thread: &str, messages: &[&str]| SmsDelete {
            thread: thread.into(),
            messages: messages.iter().map(|m| m.to_string()).collect(),
            before: None,
        };
        assert!(delete("128", &["sms:1", "mms:2"]).is_valid());
        assert!(!delete("1;2", &["sms:1"]).is_valid());
        assert!(!delete("128", &["sms:1", "mms:2) OR (1=1"]).is_valid());
        assert!(!delete("128", &["1"]).is_valid());
        let many: Vec<String> = (1..=sms::MAX_DELETE + 1)
            .map(|n| format!("sms:{n}"))
            .collect();
        assert!(
            !SmsDelete {
                thread: "128".into(),
                messages: many.clone(),
                before: None
            }
            .is_valid()
        );
        assert!(
            SmsDelete {
                thread: "128".into(),
                messages: many[..sms::MAX_DELETE].to_vec(),
                before: None
            }
            .is_valid()
        );
        // 整个会话必须有边界：不存在无边界删除。
        let bounded = |before| SmsDelete {
            thread: "128".into(),
            messages: vec![],
            before,
        };
        assert!(bounded(Some(1_700_000_000_000)).is_valid());
        assert!(!bounded(None).is_valid());
        assert!(!bounded(Some(0)).is_valid());
        assert!(!bounded(Some(-5)).is_valid());
        assert!(
            !SmsDelete {
                thread: "1;2".into(),
                messages: vec![],
                before: Some(1_700_000_000_000)
            }
            .is_valid()
        );
        // 指定了消息就是精确删除：再带边界就是错误。
        assert!(
            !SmsDelete {
                thread: "128".into(),
                messages: vec!["sms:1".into()],
                before: Some(1_700_000_000_000)
            }
            .is_valid()
        );
    }

    #[test]
    fn marking_unread_and_deleting_round_trip_on_the_wire() {
        use crate::Envelope;
        let unread = SmsMarkUnread {
            thread: "3".into(),
            message: None,
        };
        let env = Envelope::new(types::SMS_MARK_UNREAD, &unread)
            .unwrap()
            .with_id(1);
        let back = Envelope::from_cbor(&env.to_cbor()).unwrap();
        assert_eq!(
            back.expect_body::<SmsMarkUnread>(types::SMS_MARK_UNREAD)
                .unwrap(),
            unread
        );
        // 没有 `messages` 时是带边界的整个会话；空列表不会写入线路。
        let bounded = SmsDelete {
            thread: "3".into(),
            messages: vec![],
            before: Some(1_700_000_000_000),
        };
        let env = Envelope::new(types::SMS_DELETE, &bounded).unwrap();
        let Some(ciborium::Value::Map(fields)) = env.body_value().unwrap() else {
            panic!("not a map")
        };
        assert_eq!(fields.len(), 2);
        let back = Envelope::from_cbor(&env.to_cbor()).unwrap();
        assert_eq!(
            back.expect_body::<SmsDelete>(types::SMS_DELETE).unwrap(),
            bounded
        );
        let some = SmsDelete {
            thread: "3".into(),
            messages: vec!["sms:1".into(), "mms:2".into()],
            before: None,
        };
        let env = Envelope::new(types::SMS_DELETE, &some).unwrap();
        let back = Envelope::from_cbor(&env.to_cbor()).unwrap();
        assert_eq!(
            back.expect_body::<SmsDelete>(types::SMS_DELETE).unwrap(),
            some
        );
    }

    #[test]
    fn linux_unlock_enrollment_requires_a_non_root_account() {
        let request = LinuxUnlockEnroll {
            pc: DeviceId([1; 32]),
            phone: DeviceId([2; 32]),
            uid: 0,
            user_name: "root".into(),
        };
        assert!(!request.is_valid());
        assert!(
            LinuxUnlockEnroll {
                uid: 1000,
                user_name: "bee".into(),
                ..request
            }
            .is_valid()
        );
    }

    #[test]
    fn linux_unlock_signs_the_fixed_v1_transcript() {
        let challenge = LinuxUnlockChallenge {
            pc: DeviceId([0x11; 32]),
            phone: DeviceId([0xe2; 32]),
            uid: 0x0102_0304,
            nonce: [0xa3; 32],
        };
        let expected = b"sglink/linux-unlock/v1\0\
            \x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\
            \x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\x11\
            \xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\
            \xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\xe2\
            \x01\x02\x03\x04\
            \xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\
            \xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3\xa3";
        assert_eq!(challenge.signing_bytes(), expected.as_slice());
        let decoded: LinuxUnlockChallenge =
            crate::Envelope::new(types::LINUX_UNLOCK_SIGN, &challenge)
                .unwrap()
                .body()
                .unwrap();
        assert_eq!(decoded, challenge);
    }

    #[test]
    fn linux_unlock_rejects_a_challenge_with_a_short_nonce() {
        #[derive(Serialize)]
        struct ShortNonce {
            pc: DeviceId,
            phone: DeviceId,
            uid: u32,
            #[serde(with = "serde_bytes")]
            nonce: [u8; 31],
        }
        let short = ShortNonce {
            pc: DeviceId([1; 32]),
            phone: DeviceId([2; 32]),
            uid: 1000,
            nonce: [3; 31],
        };
        let envelope = crate::Envelope::new(types::LINUX_UNLOCK_SIGN, &short).unwrap();

        assert!(envelope.body::<LinuxUnlockChallenge>().is_err());
    }

    #[test]
    fn update_hints_take_known_channels_and_plain_versions_only() {
        let hint = |channel: &str, version: &str| {
            UpdateHint {
                channel: channel.into(),
                version: version.into(),
            }
            .sanitized()
        };
        assert!(hint("nightly", "0.1.5-nightly.7").is_some());
        assert!(hint("stable", "0.1.5").is_some());
        assert!(hint("beta", "0.1.5").is_none());
        assert!(hint("stable", "").is_none());
        assert!(hint("stable", "0.1.5; rm -rf /").is_none());
        assert!(hint("stable", &"9".repeat(65)).is_none());
    }

    #[test]
    fn the_phones_sound_volume_is_a_percentage() {
        assert!(MirrorVolume { level: 0 }.is_valid());
        assert!(MirrorVolume { level: 100 }.is_valid());
        assert!(!MirrorVolume { level: 101 }.is_valid());
        let env = crate::Envelope::new(types::MIRROR_VOLUME, &MirrorVolume { level: 40 }).unwrap();
        assert_eq!(
            env.body::<MirrorVolume>().unwrap(),
            MirrorVolume { level: 40 }
        );
    }

    #[test]
    fn sound_only_is_the_phones_sound_and_nothing_else() {
        let sound = MirrorStart {
            max_size: 0,
            fps: 0,
            bitrate: 0,
            audio: true,
            session: mirror::SCREEN,
            app: None,
            stay_awake: false,
            screen_off: false,
            watch: None,
            sound_only: true,
            display: None,
            app_user: None,
            window: None,
            no_prompt: false,
        };
        assert!(sound.is_valid());
        assert!(
            !MirrorStart {
                audio: false,
                ..sound.clone()
            }
            .is_valid(),
            "the sound is the point"
        );
        assert!(
            !MirrorStart {
                session: 2,
                app: Some("com.example.app".into()),
                ..sound.clone()
            }
            .is_valid()
        );
        assert!(
            !MirrorStart {
                app_user: Some(999),
                ..sound.clone()
            }
            .is_valid()
        );
        assert!(
            !MirrorStart {
                watch: Some("Chrome".into()),
                ..sound.clone()
            }
            .is_valid()
        );
        assert!(
            !MirrorStart {
                screen_off: true,
                ..sound.clone()
            }
            .is_valid(),
            "nothing about the screen"
        );
        // 它能完整往返，而没有它的请求仍表示屏幕，与以前一样。
        let env = crate::Envelope::new(types::MIRROR_START, &sound).unwrap();
        assert!(env.body::<MirrorStart>().unwrap().sound_only);
        let screen = crate::Envelope::new(
            types::MIRROR_START,
            &MirrorStart {
                sound_only: false,
                ..sound
            },
        )
        .unwrap();
        assert!(!screen.body::<MirrorStart>().unwrap().sound_only);
    }

    #[test]
    fn no_prompt_round_trips_and_older_peers_read_it() {
        // 0.1.6 手机或 PC 读写的结构：只有声音的请求，
        // 没有 `no_prompt`（#1061）。
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Older {
            max_size: u32,
            fps: u32,
            bitrate: u32,
            #[serde(default)]
            audio: bool,
            #[serde(default)]
            session: u32,
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            sound_only: bool,
        }
        let quiet = MirrorStart {
            max_size: 0,
            fps: 0,
            bitrate: 0,
            audio: true,
            session: mirror::SCREEN,
            app: None,
            stay_awake: false,
            screen_off: false,
            watch: None,
            sound_only: true,
            display: None,
            app_user: None,
            window: None,
            no_prompt: true,
        };
        assert!(quiet.is_valid());
        // 更新版本的手机按发送原样读取。
        let env = crate::Envelope::new(types::MIRROR_START, &quiet).unwrap();
        let read: MirrorStart = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(read, quiet);
        // 旧手机读取同样的只有声音的请求，`no_prompt` 被忽略。
        let old: Older = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(
            old,
            Older {
                max_size: 0,
                fps: 0,
                bitrate: 0,
                audio: true,
                session: 0,
                sound_only: true
            }
        );
        // 更新版本的手机读取旧 PC 的请求：它仍会询问。
        let env = crate::Envelope::new(types::MIRROR_START, &old).unwrap();
        let read: MirrorStart = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert!(read.sound_only && !read.no_prompt);
        assert_eq!(
            read,
            MirrorStart {
                no_prompt: false,
                ..quiet.clone()
            }
        );
        // 而允许询问的请求不会把 `no_prompt` 写入线路。
        let asking = MirrorStart {
            no_prompt: false,
            ..quiet
        };
        let env = crate::Envelope::new(types::MIRROR_START, &asking).unwrap();
        assert!(!format!("{:?}", env.body_value().unwrap()).contains("no_prompt"));
    }

    #[test]
    fn audit_73_validation_rules() {
        // 同时带 `id` 与 `ids` 的照片请求会各取一次。
        let get = PhotoGet {
            id: "a".into(),
            ids: vec!["b".into(), "a".into(), "c".into()],
            ..Default::default()
        };
        assert_eq!(get.requested_ids(), ["a", "b", "c"]);
        assert_eq!(
            PhotoGet {
                ids: vec!["b".into()],
                ..Default::default()
            }
            .requested_ids(),
            ["b"]
        );
        assert!(PhotoGet::default().requested_ids().is_empty());

        // 拨打的号码：暂停与等待符号可以，控制字符不行。
        assert!(
            CallDial {
                number: "+1 555 0100,,23#".into(),
                sim: None
            }
            .is_valid()
        );
        assert!(
            CallDial {
                number: "555;1".into(),
                sim: None
            }
            .is_valid()
        );
        assert!(
            !CallDial {
                number: "555\n0100".into(),
                sim: None
            }
            .is_valid()
        );

        // `plugged` 只保留文档列出的值。
        let battery = |plugged: &str| Battery {
            level: 50,
            charging: true,
            plugged: Some(plugged.into()),
            full_in: None,
            cell_bars: None,
            cell_type: None,
            wifi_bars: None,
        };
        assert_eq!(battery("usb").sanitized().plugged.as_deref(), Some("usb"));
        assert_eq!(battery("<b>dock</b>").sanitized().plugged, None);

        // 唤醒目标是单播网卡地址。
        assert!(parse_mac("aa:bb:cc:dd:ee:ff").is_some());
        assert!(parse_mac("01:00:5e:00:00:01").is_none(), "multicast");
        assert!(parse_mac("ff:ff:ff:ff:ff:ff").is_none(), "broadcast");

        // 被提供文件的名称是纯文件名。
        let file = |name: &str| WatchFile {
            name: name.into(),
            size: 1,
            position: 0,
        };
        assert!(file("Trip: day 1.mp4").is_valid());
        assert!(!file("..").is_valid());
        assert!(!file("a\u{7}b.mp4").is_valid());
    }

    use super::*;
    use crate::Envelope;

    fn info() -> DeviceInfo {
        DeviceInfo {
            name: "Pixel 9".into(),
            kind: DeviceKind::Phone,
            os: "android".into(),
            os_ver: "16".into(),
            model: Some("Google Pixel 9".into()),
            accent: None,
            screen: None,
            install_id: None,
        }
    }

    #[test]
    fn elevated_usb_only_runs_the_apps_own_helper_and_grants() {
        let apk = "/data/app/~~kG3x_Q==/app.sglink-Ab1-cD2==/base.apk";
        let start = ElevatedUsbStart {
            apk: apk.into(),
            token: "0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            grants: vec![
                "pm grant app.sglink android.permission.WRITE_SECURE_SETTINGS".into(),
                "appops set app.sglink RECEIVE_SENSITIVE_NOTIFICATIONS allow".into(),
                "cmd notification allow_dnd app.sglink".into(),
                "cmd notification allow_listener app.sglink/app.sglink.android.notifications.NotificationListener"
                    .into(),
            ],
        };
        assert!(start.is_valid());

        // Android 11 之前，应用的目录直接位于 /data/app 下。
        assert!(
            ElevatedUsbStart {
                apk: "/data/app/app.sglink-1/base.apk".into(),
                ..start.clone()
            }
            .is_valid()
        );
        for apk in [
            "/data/app/other.app-1/base.apk",
            "/sdcard/app.sglink/base.apk",
            // 只是包名里包含 SgLink 的其它应用。
            "/data/app/~~kG3x_Q==/com.x.app.sglink.y-Ab1==/base.apk",
            "/data/app/~~kG3x_Q==/app.sglink.evil-Ab1==/base.apk",
            "/data/app/~~kG3x_Q==/app.sglinkx-Ab1==/base.apk",
            "/data/app/app.sglink.evil-1/base.apk",
            "/data/app/~~kG3x_Q==/other-1/app.sglink-1/base.apk",
            "/data/app/~~kG3x_Q==/app.sglink/base.apk",
            "/data/app/~~kG3x_Q==/app.sglink-/base.apk",
            "/data/app/~~/app.sglink-1/base.apk",
            "/data/app/x/app.sglink-1/base.apk",
            "/data/app/app.sglink-1/../../evil/base.apk",
            "/data/app/app.sglink-1/base.apk; reboot",
            "/data/app/app.sglink-1/base.apk$(id)",
            // `CLASSPATH` 接受以 `:` 分隔的列表。
            "/data/app/app.sglink-x:sdcard/base.apk",
            "/data/app/~~kG3x_Q==/app.sglink-1:sdcard/base.apk",
        ] {
            assert!(
                !ElevatedUsbStart {
                    apk: apk.into(),
                    ..start.clone()
                }
                .is_valid(),
                "{apk}"
            );
        }
        for grant in [
            "pm grant com.other android.permission.WRITE_SECURE_SETTINGS",
            "pm grant app.sglink android.permission.X; rm -rf /sdcard",
            "pm grant app.sglink android.permission.X && reboot",
            "appops set app.sglink.evil SYSTEM_ALERT_WINDOW allow",
            "cmd notification allow_listener com.other/x.Listener",
            "cmd notification allow_dnd com.other",
            "settings put global adb_enabled 1",
            "reboot",
        ] {
            assert!(
                !ElevatedUsbStart {
                    grants: vec![grant.into()],
                    ..start.clone()
                }
                .is_valid(),
                "{grant}"
            );
        }
        assert!(
            !ElevatedUsbStart {
                token: "not-hex-token-not-hex-token-not-hex".into(),
                ..start.clone()
            }
            .is_valid()
        );
        assert!(
            !ElevatedUsbStart {
                grants: vec![start.grants[0].clone(); 9],
                ..start.clone()
            }
            .is_valid()
        );
        // 并排安装的测试构建（仅 debug 构建）可以给自己授权。
        let dev = ElevatedUsbStart {
            apk: "/data/app/~~kG3x_Q==/app.sglink.dev-Ab1-cD2==/base.apk".into(),
            grants: vec![
                "pm grant app.sglink.dev android.permission.WRITE_SECURE_SETTINGS".into(),
                "cmd notification allow_listener app.sglink.dev/app.sglink.android.notifications.NotificationListener".into(),
            ],
            ..start
        };
        assert_eq!(dev.is_valid(), cfg!(debug_assertions));
    }

    #[test]
    fn pointer_moves_stay_within_bounds_at_the_integer_limits() {
        let ok = PointerMove {
            dx: PointerMove::MAX_COUNTS,
            dy: -PointerMove::MAX_COUNTS,
            buttons: 7,
            wheel: 0,
        };
        assert!(ok.is_valid());
        for (dx, dy) in [
            (i32::MIN, 0),
            (0, i32::MIN),
            (i32::MAX, 0),
            (PointerMove::MAX_COUNTS + 1, 0),
        ] {
            assert!(!PointerMove { dx, dy, ..ok }.is_valid(), "{dx} {dy}");
        }
    }

    #[test]
    fn device_names_are_cleaned_and_capped() {
        assert_eq!(info().sanitized(), info(), "ordinary info is unchanged");

        let mut dev = info();
        // 从右到左覆盖符会让 "Pixel\u{202E}gnp.exe" 显示成 "Pixelexe.png"。
        dev.name = " Pixel\u{202E}gnp.exe\u{0007}\n ".into();
        dev.os_ver = "1".repeat(100);
        dev.model = Some("\u{2066}\u{2069}".into());
        let clean = dev.sanitized();
        assert_eq!(clean.name, "Pixelgnp.exe");
        assert_eq!(clean.os_ver.chars().count(), MAX_DEVICE_OS_CHARS);
        assert_eq!(clean.model, None);

        let long = DeviceInfo {
            name: "é".repeat(200),
            ..info()
        }
        .sanitized();
        assert_eq!(long.name.chars().count(), MAX_DEVICE_NAME_CHARS);
    }

    #[test]
    fn screen_shape_and_battery_full_in_round_trip_and_sanitize() {
        let screen = ScreenShape {
            v: 1,
            aspect: 0.45,
            corners: Some(ScreenCorners {
                tl: 0.088,
                tr: 0.088,
                br: 0.088,
                bl: 0.088,
            }),
            cutouts: vec![ScreenRect {
                x: 0.46,
                y: 0.018,
                w: 0.08,
                h: 0.036,
            }],
            cutout_path: Some("M 0.5 0.018 L 0.54 0.036 L 0.5 0.054 L 0.46 0.036 Z".into()),
        };
        let mut dev = info();
        dev.screen = Some(screen.clone());
        let env = Envelope::new(types::EVENT_DEVICE, &dev).unwrap();
        let back: DeviceInfo = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.clone().sanitized(), dev);

        // 未知 schema 版本或越界的 aspect 会干净地丢弃 screen。
        assert!(
            ScreenShape {
                v: 2,
                ..screen.clone()
            }
            .sanitized()
            .is_none()
        );
        assert!(
            ScreenShape {
                aspect: 0.05,
                ..screen.clone()
            }
            .sanitized()
            .is_none()
        );
        assert!(
            ScreenShape {
                aspect: f32::NAN,
                ..screen.clone()
            }
            .sanitized()
            .is_none()
        );

        // 非法的 SVG 路径字符或越界的 rect 坐标会被净化。
        let dirty = ScreenShape {
            v: 1,
            aspect: 0.4495,
            corners: Some(ScreenCorners {
                tl: 0.9,
                tr: -0.1,
                br: 0.08,
                bl: 0.08,
            }),
            cutouts: vec![
                ScreenRect {
                    x: -0.1,
                    y: 0.02,
                    w: 0.2,
                    h: 0.04,
                },
                ScreenRect {
                    x: 0.5,
                    y: 0.5,
                    w: 0.0,
                    h: 0.1,
                },
            ],
            cutout_path: Some("<script>alert(1)</script>".into()),
        }
        .sanitized()
        .unwrap();
        assert_eq!(
            dirty.corners,
            Some(ScreenCorners {
                tl: 0.5,
                tr: 0.0,
                br: 0.08,
                bl: 0.08
            })
        );
        assert_eq!(
            dirty.cutouts,
            vec![ScreenRect {
                x: 0.0,
                y: 0.02,
                w: 0.2,
                h: 0.04
            }]
        );
        assert!(dirty.cutout_path.is_none());

        // Battery 的 full_in 能往返，并在未充电或越界时被净化处理。
        let b = Battery {
            level: 68,
            charging: true,
            plugged: Some("usb".into()),
            full_in: Some(34),
            cell_bars: None,
            cell_type: None,
            wifi_bars: None,
        };
        let env = Envelope::new(types::EVENT_BATTERY, &b).unwrap();
        let back: Battery = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.sanitized(), b);
        assert_eq!(
            Battery {
                level: 105,
                charging: false,
                plugged: None,
                full_in: Some(25),
                cell_bars: None,
                cell_type: None,
                wifi_bars: None,
            }
            .sanitized(),
            Battery {
                level: 100,
                charging: false,
                plugged: None,
                full_in: None,
                cell_bars: None,
                cell_type: None,
                wifi_bars: None,
            }
        );
    }

    #[test]
    fn battery_signal_strength_round_trips_sanitizes_and_is_backwards_compatible() {
        let valid = Battery {
            level: 85,
            charging: false,
            plugged: None,
            full_in: None,
            cell_bars: Some(4),
            cell_type: Some("5G".into()),
            wifi_bars: Some(3),
        };
        let env = Envelope::new(types::EVENT_BATTERY, &valid).unwrap();
        let back: Battery = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.sanitized(), valid);

        // 把大于 4 的格数夹到 4，去掉控制字符，修剪空白，把 cell_type 截到 8 个字符。
        let dirty = Battery {
            level: 50,
            charging: false,
            plugged: None,
            full_in: None,
            cell_bars: Some(9),
            cell_type: Some("  5G\n\tUltraWideband  ".into()),
            wifi_bars: Some(255),
        }
        .sanitized();
        assert_eq!(dirty.cell_bars, Some(4));
        assert_eq!(dirty.cell_type.as_deref(), Some("5GUltraW"));
        assert_eq!(dirty.wifi_bars, Some(4));

        // 空白或只含控制字符的 cell_type 变为 None。
        let empty_type = Battery {
            level: 50,
            charging: false,
            plugged: None,
            full_in: None,
            cell_bars: Some(0),
            cell_type: Some(" \n\0\t ".into()),
            wifi_bars: Some(0),
        }
        .sanitized();
        assert_eq!(empty_type.cell_bars, Some(0));
        assert_eq!(empty_type.cell_type, None);
        assert_eq!(empty_type.wifi_bars, Some(0));

        // 线路上缺少 signal 字段时的向后兼容解码。
        #[derive(Serialize)]
        struct LegacyBattery {
            level: u8,
            charging: bool,
        }
        let legacy_env = Envelope::new(
            types::EVENT_BATTERY,
            &LegacyBattery {
                level: 77,
                charging: false,
            },
        )
        .unwrap();
        let decoded: Battery = Envelope::from_cbor(&legacy_env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(
            decoded,
            Battery {
                level: 77,
                charging: false,
                plugged: None,
                full_in: None,
                cell_bars: None,
                cell_type: None,
                wifi_bars: None,
            }
        );
        // 为 None 的 signal 字段不会写入线路。
        let none_env = Envelope::new(types::EVENT_BATTERY, &decoded).unwrap();
        let debug_b = format!("{:?}", none_env.body_value().unwrap());
        assert!(
            !debug_b.contains("cell_bars")
                && !debug_b.contains("cell_type")
                && !debug_b.contains("wifi_bars")
        );
    }

    #[test]
    fn hello_round_trips() {
        let hello = Hello {
            proto: 0,
            min: 0,
            app: "0.0.1".into(),
            device: info(),
            caps: vec!["core.ping".into(), "device.battery".into()],
            power: PowerLevel::Elevated,
            localsend: Some("ab".repeat(32)),
        };
        let env = Envelope::new(types::HELLO, &hello).unwrap();
        let back: Hello = Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .expect_body(types::HELLO)
            .unwrap();
        assert_eq!(back, hello);
        assert_eq!(back.localsend_fingerprint(), Some("ab".repeat(32).as_str()));
    }

    #[test]
    fn hello_localsend_fingerprint_is_hex_or_nothing() {
        let with = |f: Option<&str>| Hello {
            proto: 0,
            min: 0,
            app: "0.0.1".into(),
            device: info(),
            caps: Vec::new(),
            power: PowerLevel::Basic,
            localsend: f.map(str::to_owned),
        };
        assert_eq!(
            with(Some("0123456789ABCDEFabcdef")).localsend_fingerprint(),
            Some("0123456789ABCDEFabcdef")
        );
        assert_eq!(with(Some("random")).localsend_fingerprint(), None);
        assert_eq!(with(Some(&"a".repeat(129))).localsend_fingerprint(), None);
        assert_eq!(with(None).localsend_fingerprint(), None);
        // 旧设备的 hello 没有该字段，仍能读取。
        let old = Envelope::new(types::HELLO, &with(None)).unwrap();
        let back: Hello = Envelope::from_cbor(&old.to_cbor())
            .unwrap()
            .expect_body(types::HELLO)
            .unwrap();
        assert_eq!(back.localsend, None);
    }

    #[test]
    fn unknown_enum_values_are_tolerated() {
        #[derive(Serialize)]
        struct Raw<'a> {
            kind: &'a str,
            power: &'a str,
        }
        #[derive(Deserialize)]
        struct Parsed {
            kind: DeviceKind,
            power: PowerLevel,
        }
        let env = Envelope::new(
            "x",
            &Raw {
                kind: "watch",
                power: "root",
            },
        )
        .unwrap();
        let parsed: Parsed = env.body().unwrap();
        assert_eq!(parsed.kind, DeviceKind::Unknown);
        assert_eq!(parsed.power.effective(), PowerLevel::Basic);
    }

    fn notification() -> Notification {
        Notification {
            key: "0|com.example|1|null|10123".into(),
            app: "com.example".into(),
            app_name: "Example".into(),
            title: Some("Sam".into()),
            text: Some("Lunch?".into()),
            sub: None,
            when: 1_760_000_000_000,
            actions: vec![NotificationAction {
                id: "0".into(),
                title: "Reply".into(),
                reply: true,
            }],
            silent: false,
            ongoing: false,
            icon: Some(vec![0x89, b'P', b'N', b'G']),
            image: None,
            live: None,
            conversation: None,
        }
    }

    #[test]
    fn ongoing_is_only_sent_when_set_and_older_phones_read_as_dismissable() {
        let has_field = |env: &Envelope| match env.body_value().unwrap() {
            Some(ciborium::Value::Map(fields)) => {
                fields.iter().any(|(k, _)| k.as_text() == Some("ongoing"))
            }
            _ => false,
        };
        let plain = Envelope::new(types::NOTIFY_POSTED, &notification()).unwrap();
        assert!(!has_field(&plain));
        assert!(!plain.body::<Notification>().unwrap().ongoing);
        let sticky = Envelope::new(
            types::NOTIFY_POSTED,
            &Notification {
                ongoing: true,
                ..notification()
            },
        )
        .unwrap();
        assert!(has_field(&sticky));
        assert!(sticky.body::<Notification>().unwrap().ongoing);
    }

    #[test]
    fn notifications_round_trip_with_binary_icons() {
        let n = notification();
        let env = Envelope::new(types::NOTIFY_POSTED, &n).unwrap();
        // 图标以 CBOR 字节串传输，而不是数字数组。
        let body_val = env.body_value().unwrap();
        let icon = match &body_val {
            Some(ciborium::Value::Map(fields)) => {
                fields.iter().find(|(k, _)| k.as_text() == Some("icon"))
            }
            _ => None,
        };
        assert!(matches!(icon, Some((_, ciborium::Value::Bytes(_)))));
        let back: Notification = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, n);
    }

    #[test]
    fn sanitizing_enforces_the_limits() {
        let mut n = notification();
        n.title = Some("é".repeat(300));
        n.text = Some("  ".into());
        n.actions = (0..8)
            .map(|i| NotificationAction {
                id: i.to_string(),
                title: "Go".into(),
                reply: false,
            })
            .collect();
        n.actions.push(NotificationAction {
            id: String::new(),
            title: "No id".into(),
            reply: false,
        });
        n.icon = Some(vec![0; notify_limits::ICON_BYTES + 1]);
        n.image = Some(vec![0; notify_limits::IMAGE_BYTES + 1]);
        let n = n.sanitized().unwrap();
        assert_eq!(n.title.unwrap().chars().count(), notify_limits::TITLE_CHARS);
        assert_eq!(n.text, None, "blank text is dropped");
        assert_eq!(n.actions.len(), notify_limits::ACTIONS);
        assert_eq!(n.icon, None);
        assert_eq!(n.image, None);
    }

    #[test]
    fn conversation_notifications_are_sanitized_and_hide_content_in_debug() {
        let mut n = notification();
        n.conversation = Some(NotificationConversation {
            v: 1,
            title: "Design Team".into(),
            group: true,
            avatar: Some(vec![0xff, 0xd8]),
            messages: (0..30)
                .map(|i| NotificationChatMessage {
                    sender: Some(format!("Sender {i}")),
                    text: format!("Message {i}"),
                    time: 1_760_000_000_000 + i,
                    self_sent: i % 2 == 0,
                    avatar: Some(vec![
                        0;
                        if i == 29 {
                            notify_limits::AVATAR_BYTES + 1
                        } else {
                            4
                        }
                    ]),
                })
                .collect(),
        });
        let shown = format!("{n:?} {:?}", n.conversation);
        assert!(
            !shown.contains("Design Team") && !shown.contains("Message 29"),
            "{shown}"
        );
        let clean = n.sanitized().unwrap();
        let conv = clean.conversation.unwrap();
        assert_eq!(conv.messages.len(), notify_limits::CONVERSATION_MESSAGES);
        assert_eq!(conv.messages[0].text, "Message 5", "keeps newest messages");
        assert_eq!(
            conv.messages[1].sender, None,
            "self-sent messages drop sender name"
        );
        assert_eq!(
            conv.messages.last().unwrap().avatar,
            None,
            "oversized avatar is dropped"
        );
    }

    #[test]
    fn notifications_without_content_or_key_are_dropped() {
        let mut n = notification();
        n.title = None;
        n.text = Some(" ".into());
        assert_eq!(n.sanitized(), None);
        let mut n = notification();
        n.key = String::new();
        assert_eq!(n.sanitized(), None);
    }

    #[test]
    fn debug_output_hides_content() {
        let shown = format!("{:?}", notification());
        assert!(
            !shown.contains("Lunch") && !shown.contains("Sam"),
            "{shown}"
        );
        let action = NotifyAction {
            key: "k".into(),
            action: "0".into(),
            reply: Some("secret".into()),
        };
        assert!(!format!("{action:?}").contains("secret"));
    }

    #[test]
    fn file_offers_are_validated() {
        let offer = |id: &str, names: &[&str]| FilesOffer {
            id: id.into(),
            files: names
                .iter()
                .map(|n| FileEntry {
                    name: (*n).into(),
                    size: 1,
                    folder: None,
                    blake3: None,
                })
                .collect(),
            recording: false,
            markers: Vec::new(),
            open_on_arrival: false,
        };
        assert!(offer("abcdefghijklmnop", &["photo.jpg", "Résumé (final).pdf"]).is_valid());
        for bad in ["", ".", "..", "a/b", "a\\b", "x\u{0}y", "tab\there"] {
            assert!(!offer("abcdefghijklmnop", &[bad]).is_valid(), "{bad:?}");
        }
        assert!(!offer("short", &["a"]).is_valid(), "IDs are 16+ characters");
        assert!(!offer("abcdefghijklmnop!", &["a"]).is_valid());
        assert!(
            !offer("abcdefghijklmnop", &[]).is_valid(),
            "at least one file"
        );
        assert!(!format!("{:?}", offer("abcdefghijklmnop", &["secret.pdf"])).contains("secret"));
    }

    #[test]
    fn file_blake3_and_control_are_validated() {
        let good_hex = "a".repeat(64);
        let offer_with_hash = |blake3: Option<String>| FilesOffer {
            id: "abcdefghijklmnop".into(),
            files: vec![FileEntry {
                name: "a.bin".into(),
                size: 10,
                folder: None,
                blake3,
            }],
            recording: false,
            markers: Vec::new(),
            open_on_arrival: false,
        };
        assert!(offer_with_hash(None).is_valid());
        assert!(offer_with_hash(Some(good_hex)).is_valid());
        assert!(
            offer_with_hash(Some("0123456789abcdefABCDEF".repeat(2) + &"0".repeat(20))).is_valid()
        );
        for bad in [
            "",
            "abcd",
            &"a".repeat(63),
            &"a".repeat(65),
            &(String::from("g") + &"a".repeat(63)),
        ] {
            assert!(!offer_with_hash(Some(bad.into())).is_valid(), "{bad:?}");
        }
        assert!(
            FilesControl {
                id: "abcdefghijklmnop".into()
            }
            .is_valid()
        );
        assert!(!FilesControl { id: "short".into() }.is_valid());
        assert!(
            !FilesControl {
                id: "abcdefghijklmnop!".into()
            }
            .is_valid()
        );
    }

    #[test]
    fn open_on_arrival_offers_keep_their_document_shape() {
        let file = |folder| FileEntry {
            name: "guide.pdf".into(),
            size: 10,
            folder,
            blake3: None,
        };
        let offer = |files, recording| FilesOffer {
            id: "abcdefghijklmnop".into(),
            files,
            recording,
            markers: Vec::new(),
            open_on_arrival: true,
        };
        assert!(offer(vec![file(None)], false).is_valid());
        assert!(
            !offer(vec![file(None), file(None)], false).is_valid(),
            "only one document opens on arrival"
        );
        assert!(
            !offer(vec![file(Some("Trip".into()))], false).is_valid(),
            "folder files are not handoff documents"
        );
        assert!(
            !offer(vec![file(None)], true).is_valid(),
            "recordings are not handoff documents"
        );
    }

    #[test]
    fn folders_are_validated() {
        let offer = |folder: &str| FilesOffer {
            id: "abcdefghijklmnop".into(),
            files: vec![FileEntry {
                name: "a.jpg".into(),
                size: 1,
                folder: Some(folder.into()),
                blake3: None,
            }],
            recording: false,
            markers: Vec::new(),
            open_on_arrival: false,
        };
        for good in ["Trip", "Trip/Day 1", "Trip/Day 1/raw"] {
            assert!(offer(good).is_valid(), "{good:?}");
        }
        for bad in [
            "", "/Trip", "Trip/", "Trip//x", "Trip/..", "./x", "a\\b", "x\u{0}",
        ] {
            assert!(!offer(bad).is_valid(), "{bad:?}");
        }
        assert!(!offer(&vec!["d"; files::MAX_FOLDER_DEPTH + 1].join("/")).is_valid());
        // 没有 folder 或 blake3 时，这些字段完全不发送。
        let plain = FileEntry {
            name: "a".into(),
            size: 1,
            folder: None,
            blake3: None,
        };
        let env = Envelope::new("x", &plain).unwrap();
        let debug_b = format!("{:?}", env.body_value().unwrap());
        assert!(!debug_b.contains("folder"));
        assert!(!debug_b.contains("blake3"));
        assert!(!format!("{:?}", offer("Secret")).contains("Secret"));
    }

    #[test]
    fn recording_offers_and_markers_are_validated() {
        let rec = FilesOffer {
            id: "abcdefghijklmnop".into(),
            files: vec![FileEntry {
                name: "Recording.m4a".into(),
                size: 4096,
                folder: None,
                blake3: None,
            }],
            recording: true,
            markers: vec![
                RecordingMarker {
                    at_ms: 1200,
                    label: None,
                },
                RecordingMarker {
                    at_ms: 5400,
                    label: Some("Action item".into()),
                },
            ],
            open_on_arrival: false,
        };
        assert!(rec.is_valid());
        assert!(!format!("{:?}", rec.markers[1]).contains("Action item"));
        let env = Envelope::new(files::OFFER, &rec).unwrap();
        let back: FilesOffer = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, rec);

        // 录音必须是不带 folder 的单个文件。
        assert!(
            !FilesOffer {
                files: vec![
                    FileEntry {
                        name: "a.m4a".into(),
                        size: 1,
                        folder: None,
                        blake3: None
                    },
                    FileEntry {
                        name: "b.m4a".into(),
                        size: 1,
                        folder: None,
                        blake3: None
                    },
                ],
                ..rec.clone()
            }
            .is_valid()
        );
        assert!(
            !FilesOffer {
                files: vec![FileEntry {
                    name: "a.m4a".into(),
                    size: 1,
                    folder: Some("dir".into()),
                    blake3: None,
                }],
                ..rec.clone()
            }
            .is_valid()
        );
        // 非录音不能携带标记。
        assert!(
            !FilesOffer {
                recording: false,
                ..rec.clone()
            }
            .is_valid()
        );
        // 空白或含控制字符的标记标签会被拒绝。
        assert!(
            !FilesOffer {
                markers: vec![RecordingMarker {
                    at_ms: 0,
                    label: Some("   ".into())
                }],
                ..rec.clone()
            }
            .is_valid()
        );
        assert!(
            !FilesOffer {
                markers: vec![RecordingMarker {
                    at_ms: 0,
                    label: Some("bad\nlabel".into())
                }],
                ..rec
            }
            .is_valid()
        );
    }

    #[test]
    fn a_touch_names_its_finger_only_when_it_isnt_the_first() {
        // 手指 0 按原样发送，因此 0.1.6 手机读到的结果相同。
        let first = MirrorInput::Touch {
            action: TouchAction::Down,
            x: 0.25,
            y: 0.75,
            pointer: 0,
        };
        let env = Envelope::new(types::MIRROR_INPUT, &first).unwrap();
        let Some(ciborium::Value::Map(fields)) = env.body_value().unwrap() else {
            panic!("a touch is a map")
        };
        assert!(!fields.iter().any(|(k, _)| k.as_text() == Some("pointer")));
        assert_eq!(env.body::<MirrorInput>().unwrap(), first);

        // 来自 #739 之前 PC 的 body 没有 `pointer`：即第一根手指。
        let old = ciborium::Value::Map(vec![
            (
                ciborium::Value::Text("type".into()),
                ciborium::Value::Text("touch".into()),
            ),
            (
                ciborium::Value::Text("action".into()),
                ciborium::Value::Text("move".into()),
            ),
            (
                ciborium::Value::Text("x".into()),
                ciborium::Value::Float(0.5),
            ),
            (
                ciborium::Value::Text("y".into()),
                ciborium::Value::Float(0.5),
            ),
        ]);
        let old = Envelope::from_cbor(&Envelope::new(types::MIRROR_INPUT, &old).unwrap().to_cbor())
            .unwrap();
        assert_eq!(
            old.body::<MirrorInput>().unwrap(),
            MirrorInput::Touch {
                action: TouchAction::Move,
                x: 0.5,
                y: 0.5,
                pointer: 0
            }
        );

        // 另一根手指会说明是哪根，并能往返。
        let third = MirrorInput::Touch {
            action: TouchAction::Up,
            x: 0.1,
            y: 0.9,
            pointer: 3,
        };
        let env = Envelope::new(types::MIRROR_INPUT, &third).unwrap();
        let Some(ciborium::Value::Map(fields)) = env.body_value().unwrap() else {
            panic!("a touch is a map")
        };
        assert!(
            fields
                .iter()
                .any(|(k, v)| k.as_text() == Some("pointer") && v.as_integer() == Some(3.into()))
        );
        assert_eq!(env.body::<MirrorInput>().unwrap(), third);
        assert!(third.is_valid());
        assert_eq!(format!("{third:?}"), "Touch(Up, 3)");
        assert_eq!(format!("{first:?}"), "Touch(Down)");

        // 至多十根手指。
        let last = MirrorInput::Touch {
            action: TouchAction::Down,
            x: 0.5,
            y: 0.5,
            pointer: mirror::MAX_POINTER,
        };
        assert!(last.is_valid());
        assert!(
            !MirrorInput::Touch {
                action: TouchAction::Down,
                x: 0.5,
                y: 0.5,
                pointer: 10
            }
            .is_valid()
        );
    }

    #[test]
    fn mirror_input_is_checked() {
        let touch = MirrorInput::Touch {
            action: TouchAction::Down,
            x: 0.5,
            y: 1.0,
            pointer: 0,
        };
        assert!(touch.is_valid());
        let env = Envelope::new(types::MIRROR_INPUT, &touch).unwrap();
        assert_eq!(env.body::<MirrorInput>().unwrap(), touch);
        assert!(
            !MirrorInput::Touch {
                action: TouchAction::Up,
                x: 1.5,
                y: 0.0,
                pointer: 0
            }
            .is_valid()
        );
        assert!(
            !MirrorInput::Touch {
                action: TouchAction::Up,
                x: f32::NAN,
                y: 0.0,
                pointer: 0
            }
            .is_valid()
        );
        assert!(MirrorInput::Key { key: "back".into() }.is_valid());
        assert!(
            !MirrorInput::Key {
                key: "power".into()
            }
            .is_valid()
        );
        for key in [
            mirror_keys::COPY,
            mirror_keys::CUT,
            mirror_keys::SELECT_ALL,
            mirror_keys::LOCK,
            mirror_keys::SEND,
        ] {
            assert!(MirrorInput::Key { key: key.into() }.is_valid());
        }
        assert!(
            !MirrorInput::Text {
                text: String::new()
            }
            .is_valid()
        );
        assert!(
            !format!(
                "{:?}",
                MirrorInput::Text {
                    text: "secret".into()
                }
            )
            .contains("secret")
        );
    }

    #[test]
    fn pointer_messages_round_trip_and_are_checked() {
        let enter = PointerEnter {
            edge: PointerEdge::Right,
            y: 0.25,
        };
        assert!(enter.is_valid());
        let env = Envelope::new(types::POINTER_ENTER, &enter).unwrap();
        assert_eq!(env.body::<PointerEnter>().unwrap(), enter);
        assert!(!PointerEnter { y: 1.5, ..enter }.is_valid());
        assert!(
            !PointerEnter {
                y: f32::NAN,
                ..enter
            }
            .is_valid()
        );

        let screen = PointerScreen {
            width: 1080,
            height: 2400,
            scale: 2.0,
        };
        assert!(screen.is_valid());
        assert_eq!(
            Envelope::new(types::POINTER_ENTER, &screen)
                .unwrap()
                .body::<PointerScreen>()
                .unwrap(),
            screen
        );
        assert!(!PointerScreen { width: 0, ..screen }.is_valid());
        assert!(
            !PointerScreen {
                scale: 0.0,
                ..screen
            }
            .is_valid()
        );
        assert!(
            !PointerScreen {
                scale: f32::INFINITY,
                ..screen
            }
            .is_valid()
        );

        let moved = PointerMove {
            dx: -12,
            dy: 40,
            buttons: 1,
            wheel: -2,
        };
        assert!(moved.is_valid());
        assert_eq!(
            Envelope::new(types::POINTER_MOVE, &moved)
                .unwrap()
                .body::<PointerMove>()
                .unwrap(),
            moved
        );
        assert!(
            !PointerMove {
                dx: PointerMove::MAX_COUNTS + 1,
                ..moved
            }
            .is_valid()
        );
        assert!(
            !PointerMove {
                buttons: 8,
                ..moved
            }
            .is_valid()
        );
        // 没有按住或滚动的键、滚轮可以省略。
        #[derive(Serialize)]
        struct Bare {
            dx: i32,
            dy: i32,
        }
        let bare = Envelope::new(types::POINTER_MOVE, &Bare { dx: 3, dy: 0 }).unwrap();
        assert_eq!(
            bare.body::<PointerMove>().unwrap(),
            PointerMove {
                dx: 3,
                dy: 0,
                buttons: 0,
                wheel: 0
            }
        );

        assert!(PointerAt { x: 0.0, y: 2399.0 }.is_valid());
        assert!(!PointerAt { x: -1.0, y: 0.0 }.is_valid());
    }

    #[test]
    fn texts_to_send_are_checked() {
        let send = SmsSend {
            to: vec!["+15550100".into()],
            body: "On my way".into(),
            attachments: Vec::new(),
            sim: None,
            group: false,
        };
        assert!(send.is_valid());
        assert!(!format!("{send:?}").contains("way"));
        // 手机列出的 SIM 上（#474）；空或含控制字符的 id 不算。
        assert!(
            SmsSend {
                sim: Some("2".into()),
                ..send.clone()
            }
            .is_valid()
        );
        assert!(
            !SmsSend {
                sim: Some(String::new()),
                ..send.clone()
            }
            .is_valid()
        );
        assert!(
            !SmsSend {
                sim: Some("1\n".into()),
                ..send.clone()
            }
            .is_valid()
        );
        // 早于 SIM 支持的手机按原样读取 PC 的文本。
        let env = Envelope::new(
            types::SMS_SEND,
            &SmsSend {
                sim: Some("2".into()),
                ..send.clone()
            },
        )
        .unwrap();
        #[derive(Deserialize)]
        struct Old {
            to: Vec<String>,
            body: String,
        }
        let old: Old = env.body().unwrap();
        assert_eq!((old.to, old.body.as_str()), (send.to.clone(), "On my way"));
        assert!(
            !SmsSend {
                to: vec![],
                ..send.clone()
            }
            .is_valid()
        );
        assert!(
            !SmsSend {
                body: "  ".into(),
                ..send.clone()
            }
            .is_valid()
        );
        assert!(
            !SmsSend {
                body: "x".repeat(sms::MAX_SEND_BYTES + 1),
                ..send.clone()
            }
            .is_valid()
        );
        assert!(
            !SmsSend {
                to: vec!["1".into(); sms::MAX_RECIPIENTS + 1],
                ..send.clone()
            }
            .is_valid()
        );
        let with_image = SmsSend {
            body: String::new(),
            attachments: vec![SmsAttachment {
                mime: "image/png".into(),
                data: vec![1, 2, 3],
            }],
            ..send.clone()
        };
        assert!(
            with_image.is_valid(),
            "an image attachment can be sent without body text"
        );
        let bad_mime = SmsSend {
            attachments: vec![SmsAttachment {
                mime: "text/plain".into(),
                data: vec![1],
            }],
            ..send.clone()
        };
        assert!(!bad_mime.is_valid());
        let oversized = SmsSend {
            attachments: vec![SmsAttachment {
                mime: "image/jpeg".into(),
                data: vec![0; sms::MAX_ATTACHMENT_BYTES + 1],
            }],
            ..send
        };
        assert!(!oversized.is_valid());
    }

    #[test]
    fn a_group_text_reads_the_same_to_a_phone_from_before_it() {
        let one = SmsSend {
            to: vec!["+15550100".into(), "+15550199".into()],
            body: "Dinner at 8".into(),
            attachments: Vec::new(),
            sim: None,
            group: false,
        };
        // 不是群发：与 `group` 出现之前的字节相同。
        let plain = Envelope::new(types::SMS_SEND, &one).unwrap();
        let back: SmsSend = plain.body().unwrap();
        assert!(!back.group);
        #[derive(Serialize)]
        struct Before {
            to: Vec<String>,
            body: String,
        }
        let before = Envelope::new(
            types::SMS_SEND,
            &Before {
                to: one.to.clone(),
                body: one.body.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            plain.to_cbor(),
            before.to_cbor(),
            "group: false isn't written"
        );
        // 群发能完整往返，旧手机读取其余部分。
        let group = SmsSend {
            group: true,
            ..one.clone()
        };
        assert!(group.is_valid());
        let env = Envelope::new(types::SMS_SEND, &group).unwrap();
        assert!(env.body::<SmsSend>().unwrap().group);
        #[derive(Deserialize)]
        struct Old {
            to: Vec<String>,
            body: String,
        }
        let old: Old = env.body().unwrap();
        assert_eq!((old.to, old.body), (one.to, one.body));
    }

    #[test]
    fn calls_are_validated() {
        let call = CallState {
            id: "1".into(),
            state: calls::RINGING.into(),
            incoming: true,
            number: Some("+1 555 0100".into()),
            name: Some("Sam".into()),
            photo: Some(vec![0xff, 0xd8]),
            missed: false,
            since: None,
            controls: None,
            app: None,
            quiet: None,
        };
        assert!(call.is_valid());
        let shown = format!("{call:?}");
        assert!(!shown.contains("555") && !shown.contains("Sam"), "{shown}");
        assert!(
            !CallState {
                state: "on hold".into(),
                ..call.clone()
            }
            .is_valid()
        );
        assert!(
            !CallState {
                id: String::new(),
                ..call.clone()
            }
            .is_valid()
        );
        assert!(
            !CallState {
                photo: Some(vec![0; calls::MAX_PHOTO_BYTES + 1]),
                ..call.clone()
            }
            .is_valid()
        );
        // 缺少的字段取默认值：来电、未错过。
        let env = Envelope::new(
            "x",
            &CallState {
                number: None,
                name: None,
                photo: None,
                ..call
            },
        )
        .unwrap();
        let back: CallState = env.body().unwrap();
        assert!(
            back.incoming
                && !back.missed
                && back.number.is_none()
                && back.app.is_none()
                && back.quiet.is_none()
        );
    }

    #[test]
    fn app_calls_name_their_app() {
        let call = CallState {
            id: "app:1".into(),
            state: calls::RINGING.into(),
            incoming: true,
            number: None,
            name: Some("Sam".into()),
            photo: None,
            missed: false,
            since: None,
            controls: None,
            app: Some("WhatsApp".into()),
            quiet: None,
        };
        assert!(call.is_valid());
        let back: CallState = Envelope::new("x", &call).unwrap().body().unwrap();
        assert_eq!(back.app.as_deref(), Some("WhatsApp"));
        assert!(
            !CallState {
                app: Some("x".repeat(calls::MAX_TEXT_BYTES + 1)),
                ..call
            }
            .is_valid()
        );
    }

    #[test]
    fn a_call_says_whether_dnd_keeps_it_quiet_and_older_peers_read_it() {
        let call = CallState {
            id: "1".into(),
            state: calls::RINGING.into(),
            incoming: true,
            number: Some("+15550100".into()),
            name: None,
            photo: None,
            missed: false,
            since: None,
            controls: None,
            app: None,
            quiet: None,
        };
        // 未说明：与 `quiet` 出现之前的字节相同（#1058）。
        #[derive(Serialize, Deserialize)]
        struct Before {
            id: String,
            state: String,
            incoming: bool,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            number: Option<String>,
            #[serde(default)]
            missed: bool,
        }
        let before = Before {
            id: call.id.clone(),
            state: call.state.clone(),
            incoming: true,
            number: call.number.clone(),
            missed: false,
        };
        let plain = Envelope::new(types::CALL_STATE, &call).unwrap();
        assert_eq!(
            plain.to_cbor(),
            Envelope::new(types::CALL_STATE, &before).unwrap().to_cbor()
        );
        // 0.1.6 手机的通话读起来是未说明。
        let from_old: CallState = Envelope::new(types::CALL_STATE, &before)
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(from_old.quiet, None);
        for quiet in [false, true] {
            let said = CallState {
                quiet: Some(quiet),
                ..call.clone()
            };
            assert!(said.is_valid());
            let env = Envelope::new(types::CALL_STATE, &said).unwrap();
            assert_eq!(env.body::<CallState>().unwrap().quiet, Some(quiet));
            // 0.1.6 PC 读取其余部分。
            let old: Before = env.body().unwrap();
            assert_eq!((old.id, old.number), (call.id.clone(), call.number.clone()));
        }
    }

    #[test]
    fn photos_are_validated() {
        let photo = PhotoNew {
            id: "content:42".into(),
            name: "Screenshot_20261006.png".into(),
            size: 1000,
            taken: 1_790_000_000,
            screenshot: true,
            thumb: vec![0xff, 0xd8],
        };
        assert!(photo.is_valid());
        assert!(!format!("{photo:?}").contains("Screenshot_"));
        assert!(
            !PhotoNew {
                id: String::new(),
                ..photo.clone()
            }
            .is_valid()
        );
        assert!(
            !PhotoNew {
                id: "a b".into(),
                ..photo.clone()
            }
            .is_valid()
        );
        assert!(
            !PhotoNew {
                id: "../etc/passwd".into(),
                ..photo.clone()
            }
            .is_valid()
        );
        assert!(
            !PhotoNew {
                id: "a/b".into(),
                ..photo.clone()
            }
            .is_valid()
        );
        assert!(
            !PhotoNew {
                id: "a\\b".into(),
                ..photo.clone()
            }
            .is_valid()
        );
        assert!(
            !PhotoNew {
                id: "..".into(),
                ..photo.clone()
            }
            .is_valid()
        );
        assert!(
            !PhotoNew {
                name: "../x.png".into(),
                ..photo.clone()
            }
            .is_valid()
        );
        assert!(
            !PhotoNew {
                thumb: vec![0; photos::MAX_THUMB_BYTES + 1],
                ..photo
            }
            .is_valid()
        );
    }

    #[test]
    fn power_level_wire_names() {
        let env = Envelope::new("x", &PowerLevel::NotApplicable).unwrap();
        assert_eq!(
            env.body_value().unwrap(),
            Some(ciborium::Value::Text("n/a".into()))
        );
    }

    #[test]
    fn call_log_dial_and_contacts_round_trip_and_hide_private_fields() {
        let dial = CallDial {
            number: "+1 555 0100".into(),
            sim: None,
        };
        assert!(dial.is_valid());
        assert!(!format!("{dial:?}").contains("555"));
        assert!(
            !CallDial {
                number: "   ".into(),
                sim: None
            }
            .is_valid()
        );
        assert!(
            !CallDial {
                number: "1".repeat(calls::MAX_TEXT_BYTES + 1),
                sim: None
            }
            .is_valid()
        );
        // 要在哪张 SIM 上拨号：已校验，旧手机的消息里没有它。
        assert!(
            CallDial {
                number: "555".into(),
                sim: Some("1".into())
            }
            .is_valid()
        );
        assert!(
            !CallDial {
                number: "555".into(),
                sim: Some(String::new())
            }
            .is_valid()
        );
        assert!(
            !CallDial {
                number: "555".into(),
                sim: Some("a\nb".into())
            }
            .is_valid()
        );
        let start = CallAudioStart { id: "7".into() };
        let env = Envelope::new(types::CALL_AUDIO_START, &start).unwrap();
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<CallAudioStart>()
                .unwrap(),
            start
        );
        assert!(!CallAudioStart { id: String::new() }.is_valid());
        assert!(
            !CallAudioStart {
                id: "1".repeat(calls::MAX_ID_BYTES + 1)
            }
            .is_valid()
        );
        let old = Envelope::new(
            types::CALL_DIAL,
            &CallDial {
                number: "555".into(),
                sim: None,
            },
        )
        .unwrap();
        assert_eq!(old.body::<CallDial>().unwrap().sim, None);
        let sims = CallSims {
            sims: vec![
                CallSim {
                    id: "1".into(),
                    label: "SIM 1 · Airtel".into(),
                },
                CallSim {
                    id: "2".into(),
                    label: "SIM 2 · Jio".into(),
                },
            ],
            default: Some("2".into()),
        };
        assert!(sims.is_valid());
        let env = Envelope::new(types::CALL_SIMS, &sims).unwrap();
        assert_eq!(env.body::<CallSims>().unwrap(), sims);
        assert!(
            !CallSims {
                default: Some("3".into()),
                ..sims.clone()
            }
            .is_valid()
        );
        assert!(
            !CallSims {
                sims: vec![sims.sims[0].clone(); calls::MAX_SIMS + 1],
                default: None
            }
            .is_valid()
        );

        let entry = CallLogEntry {
            id: "10".into(),
            number: "+15550100".into(),
            name: Some("Ada Lovelace".into()),
            direction: calls::DIR_MISSED.into(),
            date: 1_760_000_000_000,
            duration: 0,
            photo: Some(vec![0xff, 0xd8]),
        };
        assert!(!format!("{entry:?}").contains("555") && !format!("{entry:?}").contains("Ada"));
        let env = Envelope::new(
            types::CALL_LOG,
            &CallLog {
                entries: vec![entry.clone()],
            },
        )
        .unwrap();
        let back: CallLog = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.entries, vec![entry]);

        let contact = Contact {
            id: "42".into(),
            name: "Ada Lovelace".into(),
            numbers: vec![ContactNumber {
                number: "+15550100".into(),
                label: Some("mobile".into()),
            }],
            starred: true,
            photo: Some(vec![0xff, 0xd8]),
        };
        assert!(!format!("{contact:?}").contains("Ada") && !format!("{contact:?}").contains("555"));
        let get = ContactsListGet {
            query: Some("Ada".into()),
            offset: 0,
            limit: 50,
        };
        assert!(!format!("{get:?}").contains("Ada"));
        let env = Envelope::new(
            types::CONTACTS_LIST,
            &ContactsList {
                contacts: vec![contact.clone()],
            },
        )
        .unwrap();
        let back: ContactsList = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.contacts, vec![contact]);
    }

    #[test]
    fn the_call_audio_test_has_its_own_names() {
        // 测试绝不与通话声音共用流操作、消息或能力。
        let ops = [
            calls::OP_DOWNLINK,
            calls::OP_UPLINK,
            calls::OP_TEST_DOWNLINK,
            calls::OP_TEST_UPLINK,
        ];
        assert!(
            ops.iter()
                .enumerate()
                .all(|(i, a)| ops.iter().skip(i + 1).all(|b| a != b))
        );
        assert_ne!(calls::AUDIO_TEST, calls::AUDIO);
        assert!(types::CALL_AUDIO_TEST_START.starts_with("call.audio."));
        assert!(types::CALL_AUDIO_TEST_STOP.starts_with("call.audio."));
        assert_ne!(types::CALL_AUDIO_TEST_START, types::CALL_AUDIO_START);
    }

    #[test]
    fn gallery_messages_round_trip_and_hide_private_fields() {
        let album = PhotoAlbum {
            id: "b1".into(),
            name: "Private Vacation".into(),
            count: 12,
            cover: Some("p1".into()),
        };
        assert!(!format!("{album:?}").contains("Vacation"));
        let env = Envelope::new(
            types::PHOTOS_ALBUMS_LIST,
            &PhotoAlbumsList {
                albums: vec![album.clone()],
            },
        )
        .unwrap();
        let back: PhotoAlbumsList = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.albums, vec![album]);

        let item = PhotoItem {
            id: "p1".into(),
            name: "secret_photo.jpg".into(),
            date: 1_790_000_000_000,
            size: 2048,
            width: 1920,
            height: 1080,
            duration: Some(5000),
            album: Some("b1".into()),
        };
        assert!(!format!("{item:?}").contains("secret_photo"));
        let env = Envelope::new(
            types::PHOTOS_ITEMS,
            &PhotoItems {
                items: vec![item.clone()],
            },
        )
        .unwrap();
        let back: PhotoItems = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.items, vec![item]);

        let thumb = PhotoThumb {
            id: "p1".into(),
            data: vec![0xff, 0xd8, 0xff],
        };
        let env = Envelope::new(
            types::PHOTOS_THUMBS_LIST,
            &PhotoThumbsList {
                thumbs: vec![thumb.clone()],
            },
        )
        .unwrap();
        let back: PhotoThumbsList = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.thumbs, vec![thumb]);

        let single = PhotoGet {
            id: "p1".into(),
            ..Default::default()
        };
        assert_eq!(single.requested_ids(), vec!["p1".to_owned()]);
        let multi = PhotoGet {
            ids: vec!["p1".into(), "p2".into()],
            ..Default::default()
        };
        assert_eq!(
            multi.requested_ids(),
            vec!["p1".to_owned(), "p2".to_owned()]
        );
    }

    #[test]
    fn photo_get_says_what_the_pc_shows_and_old_apps_still_read_it() {
        let to_view = PhotoGet {
            id: "p1".into(),
            shows: vec!["jpg".into(), "png".into()],
            ..Default::default()
        };
        let env = Envelope::new(types::PHOTOS_GET, &to_view).unwrap();
        let back: PhotoGet = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, to_view);

        // 0.1.6 之前的手机按原样读取，并按原样发送文件。
        #[derive(Debug, Deserialize)]
        struct Before {
            #[serde(default)]
            id: String,
            #[serde(default)]
            ids: Vec<String>,
        }
        let old: Before = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!((old.id.as_str(), old.ids.len()), ("p1", 0));

        // 旧 PC 的请求没有列表：按原样提供文件。
        #[derive(Serialize)]
        struct OldGet {
            id: String,
        }
        let env = Envelope::new(types::PHOTOS_GET, &OldGet { id: "p1".into() }).unwrap();
        let back: PhotoGet = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert!(back.shows.is_empty() && back.shown_formats().is_empty());
        // 要求保留时，请求就是它一直以来的那些字节。
        let to_keep = PhotoGet {
            id: "p1".into(),
            ..Default::default()
        };
        assert_eq!(
            Envelope::new(types::PHOTOS_GET, &to_keep)
                .unwrap()
                .body_value()
                .unwrap(),
            Envelope::new(types::PHOTOS_GET, &OldGet { id: "p1".into() })
                .unwrap()
                .body_value()
                .unwrap()
        );

        let messy = PhotoGet {
            shows: vec![
                " .JPG ".into(),
                "jpg".into(),
                "".into(),
                "../x".into(),
                "a".repeat(17),
                "Png".into(),
            ],
            ..Default::default()
        };
        assert_eq!(messy.shown_formats(), ["jpg", "png"]);
        let many = PhotoGet {
            shows: (0..100).map(|i| format!("f{i}")).collect(),
            ..Default::default()
        };
        assert_eq!(many.shown_formats().len(), photos::MAX_SHOWS);
    }

    #[test]
    fn remote_input_validates_and_round_trips() {
        // move、scroll 与 laser 的 datagram 往返。
        let mv = RemoteInput::Move { dx: 12.5, dy: -8.0 };
        assert!(mv.is_valid() && mv.is_datagram_allowed() && !mv.is_control_allowed());
        let dgram = mv.to_datagram();
        assert_eq!(dgram[0], remote::DATAGRAM_TAG);
        assert_eq!(RemoteInput::from_datagram(&dgram).unwrap(), mv);

        let laser = RemoteInput::Laser {
            on: true,
            x: 0.25,
            y: 0.75,
        };
        assert_eq!(
            RemoteInput::from_datagram(&laser.to_datagram()).unwrap(),
            laser
        );
        let laser_off = RemoteInput::Laser {
            on: false,
            x: 0.0,
            y: 0.0,
        };
        assert_eq!(
            RemoteInput::from_datagram(&laser_off.to_datagram()).unwrap(),
            laser_off
        );

        // 手柄双向传输；拔掉它只在可靠通道上。
        let pad = RemoteInput::Pad {
            pad: PadState {
                buttons: PadState::A | PadState::LB,
                lt: 255,
                rt: 0,
                lx: -32768,
                ly: 32767,
                rx: 5,
                ry: -5,
            },
        };
        assert!(pad.is_valid() && pad.is_datagram_allowed() && pad.is_control_allowed());
        assert_eq!(RemoteInput::from_datagram(&pad.to_datagram()).unwrap(), pad);
        assert!(RemoteInput::from_datagram(&RemoteInput::PadOff.to_datagram()).is_err());
        let env = Envelope::new(types::REMOTE_INPUT, &RemoteInput::PadOff).unwrap();
        assert_eq!(env.body::<RemoteInput>().unwrap(), RemoteInput::PadOff);
        // 0x0800 不是按键。
        assert!(
            !RemoteInput::Pad {
                pad: PadState {
                    buttons: 0x0800,
                    ..PadState::default()
                }
            }
            .is_valid()
        );

        // 在 datagram 中发送 Button 或 Key 会被拒绝。
        let click = RemoteInput::Button {
            button: MouseButton::Left,
            action: ButtonAction::Click,
        };
        assert!(click.is_valid() && click.is_control_allowed() && !click.is_datagram_allowed());
        assert!(RemoteInput::from_datagram(&click.to_datagram()).is_err());

        // 边界检查。
        assert!(
            !RemoteInput::Move {
                dx: 5000.0,
                dy: 0.0
            }
            .is_valid()
        );
        assert!(
            !RemoteInput::Move {
                dx: f32::NAN,
                dy: 0.0
            }
            .is_valid()
        );
        assert!(!RemoteInput::Scroll { dx: 0.0, dy: 250.0 }.is_valid());
        assert!(
            !RemoteInput::Laser {
                on: true,
                x: 1.2,
                y: 0.5
            }
            .is_valid()
        );
        assert!(
            !RemoteInput::Laser {
                on: true,
                x: -0.1,
                y: 0.5
            }
            .is_valid()
        );

        // 文本与按键。
        let text = RemoteInput::Text {
            text: "Hello 🐝 नमस्ते".into(),
        };
        assert!(text.is_valid());
        assert!(!format!("{text:?}").contains("Hello"));
        assert!(
            !RemoteInput::Text {
                text: String::new()
            }
            .is_valid()
        );
        assert!(
            !RemoteInput::Text {
                text: "bad\nnewline".into()
            }
            .is_valid()
        );
        assert!(
            !RemoteInput::Text {
                text: "x".repeat(remote::MAX_TEXT_BYTES + 1)
            }
            .is_valid()
        );

        for k in remote_keys::NAMED {
            assert!(
                RemoteInput::Key {
                    key: (*k).into(),
                    mods: vec![]
                }
                .is_valid(),
                "{k}"
            );
        }
        for s in remote_keys::SHORTCUTS {
            assert!(
                RemoteInput::Key {
                    key: (*s).into(),
                    mods: vec![]
                }
                .is_valid(),
                "{s}"
            );
            assert!(
                !RemoteInput::Key {
                    key: (*s).into(),
                    mods: vec![KeyMod::Ctrl]
                }
                .is_valid(),
                "{s}"
            );
        }
        assert!(
            RemoteInput::Key {
                key: "c".into(),
                mods: vec![KeyMod::Ctrl]
            }
            .is_valid()
        );
        assert!(
            RemoteInput::Key {
                key: "z".into(),
                mods: vec![KeyMod::Ctrl, KeyMod::Shift]
            }
            .is_valid()
        );
        assert!(
            !RemoteInput::Key {
                key: "c".into(),
                mods: vec![]
            }
            .is_valid(),
            "unmodified letter uses Text"
        );
        assert!(
            !RemoteInput::Key {
                key: "c".into(),
                mods: vec![KeyMod::Ctrl, KeyMod::Ctrl]
            }
            .is_valid()
        );
        assert!(
            !RemoteInput::Key {
                key: "f13".into(),
                mods: vec![]
            }
            .is_valid()
        );
        assert!(
            !RemoteInput::Key {
                key: "power".into(),
                mods: vec![]
            }
            .is_valid()
        );

        // Slide 在控制流上的往返。
        let slide = RemoteInput::Slide {
            action: SlideAction::Next,
        };
        let env = Envelope::new(types::REMOTE_INPUT, &slide).unwrap();
        assert_eq!(env.body::<RemoteInput>().unwrap(), slide);
    }

    #[test]
    fn phone_toggles_location_is_compatible_both_ways() {
        // 在位置共享出现之前的应用所读写的结构（#746）。
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Older {
            dnd: bool,
            ringer: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            flashlight: Option<bool>,
            volume: u8,
            brightness: u8,
            wifi: bool,
            bluetooth: bool,
        }
        let newer = PhoneToggles {
            dnd: true,
            ringer: ringer_modes::VIBRATE.into(),
            flashlight: None,
            volume: 30,
            brightness: 80,
            wifi: false,
            bluetooth: true,
            location: Some(true),
        };
        // 旧 PC 读取更新手机的状态，location 被忽略。
        let env = Envelope::new(types::PHONE_TOGGLES, &newer).unwrap();
        let old: Older = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(
            (
                old.dnd,
                old.ringer.as_str(),
                old.volume,
                old.wifi,
                old.bluetooth
            ),
            (true, "vibrate", 30, false, true)
        );
        // 更新 PC 读取旧手机的状态：location 未知，而不是关闭。
        let older = Older {
            dnd: false,
            ringer: ringer_modes::RING.into(),
            flashlight: Some(false),
            volume: 10,
            brightness: 20,
            wifi: true,
            bluetooth: false,
        };
        let env = Envelope::new(types::PHONE_TOGGLES, &older).unwrap();
        let read: PhoneToggles = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(read.location, None);
        assert_eq!(read.flashlight, Some(false));
        // 而不共享它的手机不会把它写入线路。
        let without = PhoneToggles {
            location: None,
            ..newer
        };
        let env = Envelope::new(types::PHONE_TOGGLES, &without).unwrap();
        assert!(!format!("{:?}", env.body_value().unwrap()).contains("location"));
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<PhoneToggles>()
                .unwrap(),
            without
        );
    }

    #[test]
    fn phone_toggles_validate_and_round_trip() {
        let state = PhoneToggles {
            dnd: false,
            ringer: ringer_modes::RING.into(),
            flashlight: Some(true),
            volume: 65,
            brightness: 50,
            wifi: true,
            bluetooth: true,
            location: Some(false),
        };
        assert!(state.is_valid());
        let env = Envelope::new(types::PHONE_TOGGLES, &state).unwrap();
        let back: PhoneToggles = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, state);

        // 没有闪光灯硬件时，`flashlight` 不会写入线路。
        let no_flash = PhoneToggles {
            flashlight: None,
            ..state.clone()
        };
        let env = Envelope::new(types::PHONE_TOGGLES, &no_flash).unwrap();
        assert!(!format!("{:?}", env.body_value().unwrap()).contains("flashlight"));
        let back: PhoneToggles = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, no_flash);

        // 非法响铃模式被拒绝；越界的 volume/brightness 在 sanitized() 中被夹紧。
        assert!(
            !PhoneToggles {
                ringer: "loud".into(),
                ..state.clone()
            }
            .is_valid()
        );
        assert_eq!(
            PhoneToggles {
                ringer: "loud".into(),
                ..state.clone()
            }
            .sanitized(),
            None
        );
        assert!(
            !PhoneToggles {
                volume: 120,
                ..state.clone()
            }
            .is_valid()
        );
        assert_eq!(
            PhoneToggles {
                volume: 120,
                brightness: 200,
                ..state
            }
            .sanitized()
            .unwrap()
            .volume,
            100
        );

        // 对每个开关 ID 与值类型的 `phone.toggle.set` 校验。
        for id in [
            toggle_ids::DND,
            toggle_ids::FLASHLIGHT,
            toggle_ids::WIFI,
            toggle_ids::BLUETOOTH,
            toggle_ids::LOCATION,
        ] {
            let set = PhoneToggleSet {
                id: id.into(),
                value: PhoneToggleValue::Bool(true),
            };
            assert!(set.is_valid(), "{id}");
            let env = Envelope::new(types::PHONE_TOGGLE_SET, &set).unwrap();
            assert_eq!(
                Envelope::from_cbor(&env.to_cbor())
                    .unwrap()
                    .body::<PhoneToggleSet>()
                    .unwrap(),
                set
            );
            assert!(
                !PhoneToggleSet {
                    id: id.into(),
                    value: PhoneToggleValue::Level(1)
                }
                .is_valid()
            );
            assert!(
                !PhoneToggleSet {
                    id: id.into(),
                    value: PhoneToggleValue::Mode("on".into())
                }
                .is_valid()
            );
        }
        for id in [toggle_ids::VOLUME, toggle_ids::BRIGHTNESS] {
            for level in [0, 50, 100] {
                let set = PhoneToggleSet {
                    id: id.into(),
                    value: PhoneToggleValue::Level(level),
                };
                assert!(set.is_valid());
                let env = Envelope::new(types::PHONE_TOGGLE_SET, &set).unwrap();
                assert_eq!(
                    Envelope::from_cbor(&env.to_cbor())
                        .unwrap()
                        .body::<PhoneToggleSet>()
                        .unwrap(),
                    set
                );
            }
            assert!(
                !PhoneToggleSet {
                    id: id.into(),
                    value: PhoneToggleValue::Level(101)
                }
                .is_valid()
            );
            assert!(
                !PhoneToggleSet {
                    id: id.into(),
                    value: PhoneToggleValue::Bool(true)
                }
                .is_valid()
            );
        }
        for mode in [
            ringer_modes::RING,
            ringer_modes::VIBRATE,
            ringer_modes::SILENT,
        ] {
            let set = PhoneToggleSet {
                id: toggle_ids::RINGER.into(),
                value: PhoneToggleValue::Mode(mode.into()),
            };
            assert!(set.is_valid());
            let env = Envelope::new(types::PHONE_TOGGLE_SET, &set).unwrap();
            assert_eq!(
                Envelope::from_cbor(&env.to_cbor())
                    .unwrap()
                    .body::<PhoneToggleSet>()
                    .unwrap(),
                set
            );
        }
        assert!(
            !PhoneToggleSet {
                id: toggle_ids::RINGER.into(),
                value: PhoneToggleValue::Mode("mute".into())
            }
            .is_valid()
        );
        assert!(
            !PhoneToggleSet {
                id: "airplane".into(),
                value: PhoneToggleValue::Bool(true)
            }
            .is_valid()
        );
    }

    #[test]
    fn magic_packet_has_sync_header_and_sixteen_mac_copies() {
        let mac = parse_mac("00-00-5E-00-53-01").unwrap();
        assert_eq!(mac, [0x00, 0x00, 0x5e, 0x00, 0x53, 0x01]);
        assert_eq!(format_mac(&mac), "00:00:5e:00:53:01");
        let pkt = magic_packet(&mac);
        assert_eq!(pkt.len(), 102);
        assert_eq!(&pkt[..6], &[0xff; 6]);
        for i in 0..16 {
            assert_eq!(&pkt[6 + i * 6..12 + i * 6], &mac);
        }
    }

    #[test]
    fn ipv4_broadcast_from_ip_and_prefix() {
        use std::net::Ipv4Addr;
        assert_eq!(
            ipv4_broadcast(Ipv4Addr::new(192, 168, 1, 42), 24),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            ipv4_broadcast(Ipv4Addr::new(10, 0, 12, 5), 16),
            Some(Ipv4Addr::new(10, 0, 255, 255))
        );
        assert_eq!(
            ipv4_broadcast(Ipv4Addr::new(172, 16, 5, 10), 20),
            Some(Ipv4Addr::new(172, 16, 15, 255))
        );
        assert_eq!(
            ipv4_broadcast(Ipv4Addr::new(192, 168, 10, 1), 30),
            Some(Ipv4Addr::new(192, 168, 10, 3))
        );
        // 非法前缀长度或不可路由的局域网地址。
        assert_eq!(ipv4_broadcast(Ipv4Addr::new(192, 168, 1, 42), 0), None);
        assert_eq!(ipv4_broadcast(Ipv4Addr::new(192, 168, 1, 42), 31), None);
        assert_eq!(ipv4_broadcast(Ipv4Addr::new(192, 168, 1, 42), 32), None);
        assert_eq!(ipv4_broadcast(Ipv4Addr::UNSPECIFIED, 24), None);
        assert_eq!(ipv4_broadcast(Ipv4Addr::LOCALHOST, 8), None);
        assert_eq!(ipv4_broadcast(Ipv4Addr::new(169, 254, 10, 20), 16), None);
        assert_eq!(ipv4_broadcast(Ipv4Addr::new(224, 0, 0, 1), 24), None);
        assert_eq!(ipv4_broadcast(Ipv4Addr::BROADCAST, 24), None);
    }

    #[test]
    fn wake_info_validates_sanitizes_and_round_trips() {
        let info = PcWakeInfo {
            macs: vec!["00:00:5e:00:53:01".into(), "00:00:5e:00:53:02".into()],
            broadcasts: vec!["192.168.1.255".into()],
        };
        assert!(info.is_valid());
        let debug = format!("{info:?}");
        assert!(
            !debug.contains("38:a7") && !debug.contains("192.168"),
            "{debug}"
        );

        let env = Envelope::new(types::PC_WAKE_INFO, &info).unwrap();
        let back: PcWakeInfo = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, info);

        let stored = info.to_storage_string();
        assert_eq!(PcWakeInfo::from_storage_str(&stored), Some(info.clone()));
        assert_eq!(PcWakeInfo::from_storage_str(""), None);

        // 空的 wake_info（关闭 pc_actions 时发送）在线路上是合法的。
        let empty = PcWakeInfo::default();
        assert!(empty.is_valid());
        assert_eq!(empty.to_storage_string(), "");

        // 非法 MAC 与广播地址会被 is_valid 拒绝、被 sanitized 剥离。
        for bad_mac in [
            "",
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "FF-FF-FF-FF-FF-FF",
            "00:00:5e:00:53",
            "00:00:5e:00:53:01:00",
            "00:00:5e:00:53:zz",
        ] {
            assert!(
                !PcWakeInfo {
                    macs: vec![bad_mac.into()],
                    broadcasts: vec![]
                }
                .is_valid(),
                "{bad_mac}"
            );
        }
        for bad_ip in [
            "",
            "0.0.0.0",
            "127.0.0.1",
            "169.254.1.255",
            "224.0.0.251",
            "not-an-ip",
        ] {
            assert!(
                !PcWakeInfo {
                    macs: vec!["00:00:5e:00:53:01".into()],
                    broadcasts: vec![bad_ip.into()]
                }
                .is_valid(),
                "{bad_ip}"
            );
        }

        let messy = PcWakeInfo {
            macs: vec![
                "00-00-5E-00-53-01".into(),
                "00:00:5e:00:53:01".into(),
                "00:00:00:00:00:00".into(),
            ],
            broadcasts: vec![
                "192.168.1.255".into(),
                "192.168.1.255".into(),
                "127.0.0.1".into(),
            ],
        }
        .sanitized();
        assert_eq!(messy.macs, vec!["00:00:5e:00:53:01"]);
        assert_eq!(messy.broadcasts, vec!["192.168.1.255"]);
    }

    #[test]
    fn deck_tile_pictures_are_small_square_pngs_named_by_hex_ids() {
        let png = |w: u32, h: u32, len: usize| {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            bytes.extend_from_slice(&w.to_be_bytes());
            bytes.extend_from_slice(&h.to_be_bytes());
            bytes.resize(len, 0);
            bytes
        };
        assert!(deck_image::is_valid_png(&png(192, 192, 4000)));
        assert!(deck_image::is_valid_png(&png(256, 128, 4000)));
        assert!(!deck_image::is_valid_png(&png(257, 192, 4000)), "too wide");
        assert!(!deck_image::is_valid_png(&png(0, 192, 4000)));
        assert!(
            !deck_image::is_valid_png(&png(192, 192, deck_image::MAX_BYTES + 1)),
            "too big"
        );
        assert!(!deck_image::is_valid_png(
            b"GIF89a not a png at all, but long enough"
        ));

        assert!(deck_image::is_valid_id("0123456789abcdef0123456789abcdef"));
        assert!(!deck_image::is_valid_id("0123456789ABCDEF0123456789ABCDEF"));
        assert!(!deck_image::is_valid_id("../../etc/passwd0123456789abcdef"));
        assert!(
            DeckImageGet {
                id: "0123456789abcdef0123456789abcdef".into()
            }
            .is_valid()
        );

        let image = DeckImage {
            id: "0123456789abcdef0123456789abcdef".into(),
            png: png(64, 64, 100),
        };
        let env = Envelope::new(types::DECK_IMAGE_DATA, &image).unwrap();
        let back: DeckImage = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, image);
        assert!(
            !format!("{image:?}").contains("PNG"),
            "never prints the picture"
        );
    }

    #[test]
    fn deck_layout_state_and_press_validate_sanitize_and_round_trip() {
        let layout = DeckLayout::default_layout();
        assert!(layout.is_valid());
        assert_eq!(layout.pages.len(), 1);
        assert!(layout.tile("play_pause").is_some());
        assert!(layout.tile("mic_mute").is_some());
        assert!(layout.tile("lock_pc").is_some());
        assert!(layout.tile("screenshot").is_some());
        assert!(layout.tile("show_desktop").is_some());

        // Debug 输出隐藏用户标签与页名。
        let dbg = format!("{layout:?}");
        assert!(
            !dbg.contains("Play / pause") && !dbg.contains("Main"),
            "{dbg}"
        );

        let env = Envelope::new(types::DECK_LAYOUT, &layout).unwrap();
        let back: DeckLayout = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, layout);

        // 跨页重复的磁贴 ID 非法，会被 sanitized() 去重。
        let dup_tile = layout.pages[0].tiles[0].clone();
        let with_dup = DeckLayout {
            pages: vec![
                layout.pages[0].clone(),
                DeckPage {
                    id: "page2".into(),
                    name: "Second".into(),
                    tiles: vec![dup_tile],
                },
            ],
        };
        assert!(!with_dup.is_valid());
        let clean = with_dup.sanitized().unwrap();
        assert!(clean.is_valid());
        assert!(clean.pages[1].tiles.is_empty());

        // 未知的图标/颜色在 sanitized() 中回退到动作类型的默认值。
        let fallback = DeckTile {
            id: "cmd1".into(),
            label: "  Build\nnow  ".into(),
            icon: "unknown_icon".into(),
            color: "unknown_color".into(),
            kind: deck_kinds::RUN_COMMAND.into(),
            needs_commands: false,
            image: Some("not-an-image-id".into()),
        }
        .sanitized()
        .unwrap();
        assert_eq!(
            fallback.image, None,
            "an image ID that can't be fetched is dropped"
        );
        assert_eq!(fallback.label, "Buildnow");
        assert_eq!(fallback.icon, deck_icons::TERMINAL);
        assert_eq!(fallback.color, deck_colors::CORAL);

        // 空页列表被拒绝。
        assert!(!DeckLayout { pages: vec![] }.is_valid());
        assert_eq!(DeckLayout { pages: vec![] }.sanitized(), None);

        // 实时状态往返与状态格式化。
        let state = DeckState {
            playing: true,
            volume: 72,
            muted: false,
            mic_muted: Some(true),
            output_devices: vec![
                AudioOutputDevice {
                    id: "out:speakers".into(),
                    name: "Speakers (Realtek Audio)".into(),
                    is_default: true,
                },
                AudioOutputDevice {
                    id: "out:headphones".into(),
                    name: "Headphones".into(),
                    is_default: false,
                },
            ],
            toggles_on: vec!["mon".into()],
            wifi: None,
            bluetooth: None,
        };
        assert!(state.is_valid());
        assert_eq!(
            state.default_output_name(),
            Some("Speakers (Realtek Audio)")
        );
        assert!(!format!("{:?}", state.output_devices[0]).contains("Realtek"));
        assert_eq!(
            state.tile_status(deck_kinds::MEDIA_PLAY_PAUSE).as_deref(),
            Some("Playing")
        );
        assert_eq!(
            state.tile_status(deck_kinds::VOLUME_UP).as_deref(),
            Some("72%")
        );
        assert_eq!(
            state.tile_status(deck_kinds::MIC_MUTE).as_deref(),
            Some("Muted")
        );
        assert_eq!(state.tile_status(deck_kinds::LOCK_PC), None);
        let env = Envelope::new(types::DECK_STATE, &state).unwrap();
        let back: DeckState = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, state);

        // PC 音频设置的校验与往返。
        let audio_set = PcAudioSet {
            volume: Some(65),
            muted: Some(false),
            output: None,
            keys: false,
        };
        assert!(audio_set.is_valid());
        let env = Envelope::new(types::PC_AUDIO_SET, &audio_set).unwrap();
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<PcAudioSet>()
                .unwrap(),
            audio_set
        );
        // 音量键标志会写入线路，且仅在设置时写入：此前版本的 PC
        // 读到的是同样的音量。
        let from_keys = PcAudioSet {
            keys: true,
            ..audio_set.clone()
        };
        let env = Envelope::new(types::PC_AUDIO_SET, &from_keys).unwrap();
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<PcAudioSet>()
                .unwrap(),
            from_keys
        );
        #[derive(Deserialize)]
        struct BeforeKeys {
            volume: Option<u8>,
        }
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<BeforeKeys>()
                .unwrap()
                .volume,
            Some(65)
        );
        let env = Envelope::new(types::PC_AUDIO_SET, &audio_set).unwrap();
        assert!(
            !env.to_cbor().windows(4).any(|w| w == b"keys"),
            "left out unless set"
        );
        assert!(!PcAudioSet::default().is_valid());
        assert!(
            !PcAudioSet {
                volume: Some(101),
                ..Default::default()
            }
            .is_valid()
        );
        assert!(
            PcAudioSet {
                volume: Some(201),
                ..Default::default()
            }
            .is_valid()
        );
        assert!(
            !PcAudioSet {
                volume: Some(201),
                muted: Some(true),
                ..Default::default()
            }
            .is_valid()
        );
        assert!(
            !PcAudioSet {
                volume: Some(200),
                output: Some("headphones".into()),
                ..Default::default()
            }
            .is_valid()
        );

        // 切换输出：只给一个 ID 就够，并会写入线路。
        let switch = PcAudioSet {
            output: Some("{0.0.0.00000000}.{headphones}".into()),
            ..Default::default()
        };
        assert!(switch.is_valid());
        let env = Envelope::new(types::PC_AUDIO_SET, &switch).unwrap();
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<PcAudioSet>()
                .unwrap(),
            switch
        );
        assert!(
            !format!("{switch:?}").contains("headphones"),
            "the device ID stays out of logs"
        );
        for bad in [
            String::new(),
            "  ".into(),
            "a\nb".into(),
            "x".repeat(deck::MAX_DEVICE_ID_BYTES + 1),
        ] {
            assert!(
                !PcAudioSet {
                    output: Some(bad),
                    ..Default::default()
                }
                .is_valid()
            );
        }

        // Press 的校验。
        let press = DeckPress {
            tile: "play_pause".into(),
        };
        assert!(press.is_valid());
        let env = Envelope::new(types::DECK_PRESS, &press).unwrap();
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<DeckPress>()
                .unwrap(),
            press
        );
        assert!(
            !DeckPress {
                tile: String::new()
            }
            .is_valid()
        );
        assert!(
            !DeckPress {
                tile: "bad tile!".into()
            }
            .is_valid()
        );
    }

    #[test]
    fn storage_paths_and_messages_validate_and_round_trip() {
        assert!(is_valid_storage_dir_path(""));
        assert!(!is_valid_storage_path(""));
        for good in [
            "DCIM",
            "DCIM/Camera/IMG_001.jpg",
            "Download/Report (2026) ✓.pdf",
            ".hidden/file.txt",
        ] {
            assert!(is_valid_storage_path(good), "{good}");
            assert!(is_valid_storage_dir_path(good), "{good}");
        }
        for bad in [
            "/",
            "/DCIM",
            "DCIM/",
            "DCIM//Camera",
            ".",
            "..",
            "../etc/passwd",
            "DCIM/../secret",
            "DCIM/.",
            "DCIM\\Camera",
            "C:\\Windows",
            "bad\0name",
            "bad\nname",
        ] {
            assert!(!is_valid_storage_path(bad), "{bad}");
            assert!(!is_valid_storage_dir_path(bad), "{bad}");
        }
        let deep = vec!["a"; storage::MAX_SEGMENTS + 1].join("/");
        assert!(!is_valid_storage_path(&deep));
        let long_seg = "x".repeat(storage::MAX_NAME_BYTES + 1);
        assert!(!is_valid_storage_path(&long_seg));

        let entry = StorageEntry {
            name: "photo.jpg".into(),
            size: 123_456,
            modified: 1_750_000_000_000,
            is_dir: false,
        };
        assert!(entry.is_valid());
        assert!(!format!("{entry:?}").contains("photo.jpg"));
        let dir_entry = StorageEntry {
            name: "DCIM".into(),
            size: 999,
            modified: -5,
            is_dir: true,
        }
        .sanitized()
        .unwrap();
        assert_eq!(dir_entry.size, 0);
        assert_eq!(dir_entry.modified, 0);

        let entries = StorageEntries {
            entries: vec![entry, dir_entry],
            more: false,
        };
        let env = Envelope::new(types::STORAGE_ENTRIES, &entries).unwrap();
        let back: StorageEntries = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, entries);

        let read = StorageRead {
            path: "DCIM/photo.jpg".into(),
            offset: 4096,
            length: Some(65536),
        };
        assert!(read.is_valid());
        assert!(!format!("{read:?}").contains("photo.jpg"));
        let env = Envelope::new(types::STORAGE_READ, &read).unwrap();
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<StorageRead>()
                .unwrap(),
            read
        );

        let write = StorageWriteOffer {
            id: "up-1".into(),
            path: "Download/notes.txt".into(),
            size: 512,
            modified: Some(1_750_000_000_000),
            blake3: None,
        };
        assert!(write.is_valid());
        assert!(!format!("{write:?}").contains("notes.txt"));
        let env = Envelope::new(types::STORAGE_WRITE, &write).unwrap();
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<StorageWriteOffer>()
                .unwrap(),
            write
        );

        // 写入的应答会说明其日期是否为文件自己的日期。0.1.6 之前的
        // 对端不发送它，并按以前的方式读取新的应答。
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Before016 {
            size: u64,
            modified: i64,
        }
        let done = StorageWriteDone {
            size: 512,
            modified: 1_750_000_000_000,
            actual: true,
        };
        let env = Envelope::from_cbor(
            &Envelope::new(types::STORAGE_WRITE_DONE, &done)
                .unwrap()
                .to_cbor(),
        )
        .unwrap();
        assert_eq!(env.body::<StorageWriteDone>().unwrap(), done);
        assert_eq!(
            env.body::<Before016>().unwrap(),
            Before016 {
                size: 512,
                modified: 1_750_000_000_000
            }
        );
        let old = Before016 {
            size: 512,
            modified: 1_750_000_000_000,
        };
        let env = Envelope::from_cbor(
            &Envelope::new(types::STORAGE_WRITE_DONE, &old)
                .unwrap()
                .to_cbor(),
        )
        .unwrap();
        assert!(!env.body::<StorageWriteDone>().unwrap().actual);

        let rename = StorageRename {
            from: "a.txt".into(),
            to: "b.txt".into(),
            replace: false,
        };
        assert!(rename.is_valid());
        assert!(
            !StorageRename {
                from: "a.txt".into(),
                to: "a.txt".into(),
                replace: true
            }
            .is_valid()
        );
        // 来自 `replace` 之前的重命名读起来像从不替换，
        // 而不替换在线上看起来与以前一样。
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct Before017 {
            from: String,
            to: String,
        }
        let old = Before017 {
            from: "a.txt".into(),
            to: "b.txt".into(),
        };
        let env = Envelope::from_cbor(
            &Envelope::new(types::STORAGE_RENAME, &old)
                .unwrap()
                .to_cbor(),
        )
        .unwrap();
        assert_eq!(env.body::<StorageRename>().unwrap(), rename);
        let env = Envelope::from_cbor(
            &Envelope::new(types::STORAGE_RENAME, &rename)
                .unwrap()
                .to_cbor(),
        )
        .unwrap();
        assert_eq!(env.body::<Before017>().unwrap(), old);
        let replacing = StorageRename {
            replace: true,
            ..rename
        };
        let env = Envelope::from_cbor(
            &Envelope::new(types::STORAGE_RENAME, &replacing)
                .unwrap()
                .to_cbor(),
        )
        .unwrap();
        assert!(env.body::<StorageRename>().unwrap().replace);
    }

    #[test]
    fn play_on_phone_messages_validate() {
        let offer = MediaWatch {
            player: "Chrome".into(),
            title: Some("A video".into()),
            file: None,
        };
        assert!(offer.is_valid());
        assert!(
            !MediaWatch {
                player: String::new(),
                title: None,
                file: None
            }
            .is_valid()
        );
        assert!(
            !MediaWatch {
                player: "p".repeat(257),
                title: None,
                file: None
            }
            .is_valid()
        );
        assert!(
            !MediaWatch {
                player: "Chrome".into(),
                title: Some("t".repeat(257)),
                file: None
            }
            .is_valid()
        );

        // 文件提供：纯文件名加大小；在线路上原样传输。
        let file = WatchFile {
            name: "Holiday.mp4".into(),
            size: 1_000,
            position: 61_500,
        };
        let with_file = MediaWatch {
            player: "vlc.exe".into(),
            title: None,
            file: Some(file.clone()),
        };
        assert!(with_file.is_valid());
        let env = Envelope::new(types::MEDIA_WATCH, &with_file).unwrap();
        assert_eq!(
            Envelope::from_cbor(&env.to_cbor())
                .unwrap()
                .body::<MediaWatch>()
                .unwrap(),
            with_file
        );
        for bad in [
            WatchFile {
                name: String::new(),
                ..file.clone()
            },
            WatchFile {
                name: "a/b.mp4".into(),
                ..file.clone()
            },
            WatchFile {
                name: "a\\b.mp4".into(),
                ..file.clone()
            },
            WatchFile {
                size: 0,
                ..file.clone()
            },
        ] {
            assert!(
                !MediaWatch {
                    file: Some(bad.clone()),
                    ..with_file.clone()
                }
                .is_valid(),
                "{bad:?}"
            );
        }

        let screen = MirrorStart {
            max_size: 1280,
            fps: 30,
            bitrate: 4_000_000,
            audio: true,
            session: mirror::SCREEN,
            app: None,
            stay_awake: false,
            screen_off: false,
            watch: Some("Chrome".into()),
            sound_only: false,
            display: None,
            app_user: None,
            window: None,
            no_prompt: false,
        };
        assert!(screen.is_valid());
        // 观看仅针对 PC 的屏幕会话，绝不带应用。
        assert!(
            !MirrorStart {
                session: 3,
                ..screen.clone()
            }
            .is_valid()
        );
        assert!(
            !MirrorStart {
                session: 3,
                app: Some("com.example.app".into()),
                ..screen.clone()
            }
            .is_valid()
        );
        assert!(
            !MirrorStart {
                app_user: Some(10),
                ..screen.clone()
            }
            .is_valid()
        );
        assert!(
            !MirrorStart {
                watch: Some(String::new()),
                ..screen.clone()
            }
            .is_valid()
        );
        // 旧 PC 和手机不发送它。
        let plain = MirrorStart {
            watch: None,
            ..screen
        };
        // 要观看的 PC 屏幕以 `display` 传输；旧 PC 忽略它。
        let on_second = MirrorStart {
            display: Some(1),
            ..plain.clone()
        };
        assert!(on_second.is_valid());
        let env = crate::Envelope::new(types::MIRROR_START, &on_second).unwrap();
        assert_eq!(env.body::<MirrorStart>().unwrap().display, Some(1));
        // 次级/克隆的 Android 用户配置要求有效的应用和非零用户 ID。
        let cloned_app = MirrorStart {
            session: 2,
            app: Some("com.example.chat".into()),
            app_user: Some(999),
            ..plain.clone()
        };
        assert!(cloned_app.is_valid());
        assert!(
            !MirrorStart {
                app_user: Some(0),
                ..cloned_app.clone()
            }
            .is_valid(),
            "main user 0 travels as None"
        );
        assert!(
            !MirrorStart {
                app_user: Some(mirror::MAX_APP_USER + 1),
                ..cloned_app.clone()
            }
            .is_valid(),
            "user id out of range"
        );
        let env = crate::Envelope::new(types::MIRROR_START, &cloned_app).unwrap();
        assert_eq!(env.body::<MirrorStart>().unwrap().app_user, Some(999));

        assert_eq!(app_key("com.example.chat", None), "com.example.chat");
        assert_eq!(app_key("com.example.chat", Some(0)), "com.example.chat");
        assert_eq!(
            app_key("com.example.chat", Some(999)),
            "com.example.chat.999"
        );
        assert_eq!(
            parse_app_key("com.example.chat"),
            Some(("com.example.chat", None))
        );
        assert_eq!(
            parse_app_key("com.example.chat.999"),
            Some(("com.example.chat", Some(999)))
        );
        assert_eq!(parse_app_key("com.example.chat.0"), None);
        assert_eq!(parse_app_key("com.example.chat.09"), None);
        assert_eq!(parse_app_key("not a package.999"), None);
        assert_eq!(parse_app_key("com.example.chat.100001"), None);

        let apps = PhoneApps {
            apps: vec![
                PhoneApp {
                    pkg: "com.example.chat".into(),
                    label: "Chat".into(),
                    icon: None,
                    user_id: None,
                    profile_kind: None,
                    off: false,
                },
                PhoneApp {
                    pkg: "com.example.chat".into(),
                    label: "Chat".into(),
                    icon: None,
                    user_id: Some(10),
                    profile_kind: Some("work".into()),
                    off: false,
                },
                PhoneApp {
                    pkg: "com.example.chat".into(),
                    label: "Chat".into(),
                    icon: None,
                    user_id: Some(999),
                    profile_kind: Some("clone".into()),
                    off: false,
                },
            ],
        };
        let env = crate::Envelope::new(types::MIRROR_APPS, &apps).unwrap();
        assert_eq!(env.body::<PhoneApps>().unwrap(), apps);

        let window = MirrorStart {
            window: Some("123:456:789".into()),
            audio: false,
            ..plain.clone()
        };
        assert!(window.is_valid());
        let env = Envelope::new(types::MIRROR_START, &window).unwrap();
        assert_eq!(env.body::<MirrorStart>().unwrap(), window);
        assert!(
            !MirrorStart {
                display: Some(1),
                ..window.clone()
            }
            .is_valid()
        );
        assert!(
            !MirrorStart {
                audio: true,
                ..window.clone()
            }
            .is_valid()
        );
        assert!(
            !MirrorStart {
                window: Some(String::new()),
                ..window
            }
            .is_valid()
        );
        let many = MirrorDisplays {
            displays: (0..=mirror::MAX_DISPLAYS as u32)
                .map(|id| MirrorDisplay {
                    id,
                    width: 1920,
                    height: 1080,
                    primary: id == 0,
                    preview: Vec::new(),
                })
                .collect(),
            ..Default::default()
        };
        assert!(!many.is_valid(), "at most MAX_DISPLAYS");
        let mut two = MirrorDisplays {
            displays: many.displays[..2].to_vec(),
            ..Default::default()
        };
        assert!(two.is_valid());
        two.displays[0]
            .preview
            .resize(mirror::MAX_PREVIEW_BYTES + 1, 0);
        assert!(!two.is_valid(), "preview must fit the byte limit");
        let mut windows = MirrorWindows {
            windows: vec![MirrorWindow {
                id: "123:456:789".into(),
                title: "Test window".into(),
                preview: vec![0; mirror::MAX_PREVIEW_BYTES],
            }],
            ..Default::default()
        };
        assert!(
            windows.is_valid(),
            "window previews may reach the shared limit"
        );
        windows.windows[0].preview.push(0);
        assert!(
            !windows.is_valid(),
            "window previews share the display limit"
        );
        let mut bytes = Vec::new();
        ciborium::into_writer(&plain, &mut bytes).unwrap();
        let back: MirrorStart = ciborium::from_reader(bytes.as_slice()).unwrap();
        assert_eq!(back, plain);
    }

    #[test]
    fn app_manage_round_trips_and_older_peers_read_it() {
        let ask = AppManage {
            pkg: "com.example.chat".into(),
            action: app_manage::CLEAR_DATA.into(),
        };
        assert!(ask.is_valid());
        let env = Envelope::new(types::MIRROR_APP_MANAGE, &ask).unwrap();
        let back: AppManage = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, ask);

        // 较新 PC 的动作仍是合法消息：手机回答 UNSUPPORTED。
        let newer = AppManage {
            pkg: "com.example.chat".into(),
            action: "remove".into(),
        };
        assert!(newer.is_valid());
        assert!(!app_manage::is_action(&newer.action));
        for action in app_manage::ACTIONS {
            assert!(app_manage::is_action(action), "{action}");
            assert!(
                AppManage {
                    pkg: "com.example.chat".into(),
                    action: action.into()
                }
                .is_valid()
            );
        }
        let long_pkg = "a.b".repeat(200);
        for pkg in [
            "",
            "chat",
            "com..chat",
            "com.example.chat;reboot",
            "-k com.example",
            long_pkg.as_str(),
        ] {
            assert!(
                !AppManage {
                    pkg: pkg.into(),
                    action: app_manage::OFF.into()
                }
                .is_valid(),
                "{pkg}"
            );
        }
        let long_action = "x".repeat(33);
        for action in ["", "Off", "off now", "off;reboot", long_action.as_str()] {
            assert!(
                !AppManage {
                    pkg: "com.example.chat".into(),
                    action: action.into()
                }
                .is_valid(),
                "{action}"
            );
        }

        // 只有打开应用信息和停止应用无需手机的开关。
        assert!(!app_manage::needs_switch(app_manage::INFO));
        assert!(!app_manage::needs_switch(app_manage::FORCE_STOP));
        for action in [
            app_manage::CLEAR_DATA,
            app_manage::OFF,
            app_manage::ON,
            "remove",
        ] {
            assert!(app_manage::needs_switch(action), "{action}");
        }

        // 没有消息体的请求（0.1.7 之前的 PC）不请求已停用的应用。
        assert_eq!(
            Envelope::empty(types::MIRROR_APPS)
                .body::<AppsQuery>()
                .unwrap(),
            AppsQuery::default()
        );
        let with_off = Envelope::new(types::MIRROR_APPS, &AppsQuery { off: true }).unwrap();
        assert!(
            Envelope::from_cbor(&with_off.to_cbor())
                .unwrap()
                .body::<AppsQuery>()
                .unwrap()
                .off
        );
        // ……空的查询在线上保持为空 map。
        let plain = Envelope::new(types::MIRROR_APPS, &AppsQuery::default()).unwrap();
        assert_eq!(
            plain.body_value().unwrap(),
            Some(ciborium::Value::Map(Vec::new()))
        );

        // `off` 仅在设置时传输，旧的应答读作已启用。
        let on = PhoneApp {
            pkg: "com.example.chat".into(),
            label: "Chat".into(),
            icon: None,
            user_id: None,
            profile_kind: None,
            off: false,
        };
        let turned_off = PhoneApp {
            off: true,
            ..on.clone()
        };
        let env = Envelope::new(
            types::MIRROR_APPS,
            &PhoneApps {
                apps: vec![on.clone(), turned_off.clone()],
            },
        )
        .unwrap();
        let back: PhoneApps = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.apps, vec![on.clone(), turned_off]);
        let mut bytes = Vec::new();
        ciborium::into_writer(&on, &mut bytes).unwrap();
        let fields: ciborium::Value = ciborium::from_reader(bytes.as_slice()).unwrap();
        let keys: Vec<_> = fields
            .as_map()
            .unwrap()
            .iter()
            .filter_map(|(k, _)| k.as_text())
            .collect();
        assert!(!keys.contains(&"off"), "{keys:?}");

        // 拒绝是 PC 能区分的错误码，而不是散文。
        for code in [app_manage::SWITCH_OFF, app_manage::PROTECTED] {
            let env = Envelope::error(crate::ErrorCode::Other(code.into()), "no");
            let body: ErrorBody = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
            assert_eq!(body.code.as_str(), code);
        }
    }

    #[test]
    fn webcam_messages_validate_and_round_trip() {
        let start = WebcamStart::default();
        assert!(start.is_valid());
        let env = Envelope::new(types::WEBCAM_START, &start).unwrap();
        let back: WebcamStart = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, start);

        let front_1080 = WebcamStart {
            camera: webcam::CAMERA_FRONT.into(),
            width: 1920,
            height: 1080,
            fps: 30,
            bitrate: 8_000_000,
        };
        assert!(front_1080.is_valid());
        assert!(
            !WebcamStart {
                camera: "telephoto".into(),
                ..start.clone()
            }
            .is_valid()
        );
        assert!(
            !WebcamStart {
                width: 100,
                ..start.clone()
            }
            .is_valid()
        );
        assert!(!WebcamStart { fps: 0, ..start }.is_valid());

        let cfg = WebcamConfig {
            codec: webcam::H264.into(),
            width: 1280,
            height: 720,
            camera: webcam::CAMERA_BACK.into(),
            fps: 30,
            max_height: 1080,
        };
        assert!(cfg.is_valid());
        assert_eq!(WebcamConfig::from_cbor(&cfg.to_cbor()).unwrap(), cfg);
        let hevc = WebcamConfig {
            codec: webcam::H265.into(),
            ..cfg.clone()
        };
        assert!(hevc.is_valid());
        assert_eq!(WebcamConfig::from_cbor(&hevc.to_cbor()).unwrap(), hevc);
        assert!(
            !WebcamConfig {
                codec: "vp8".into(),
                ..cfg.clone()
            }
            .is_valid()
        );
        assert!(!WebcamConfig { width: 0, ..cfg }.is_valid());

        // 0.1.5 之前的手机不说其摄像头能做什么：4K 仍会被提供。
        #[derive(Serialize)]
        struct Before {
            codec: &'static str,
            width: u32,
            height: u32,
            camera: &'static str,
            fps: u32,
        }
        let mut old = Vec::new();
        let before = Before {
            codec: webcam::H264,
            width: 1920,
            height: 1080,
            camera: webcam::CAMERA_FRONT,
            fps: 30,
        };
        ciborium::into_writer(&before, &mut old).unwrap();
        assert_eq!(WebcamConfig::from_cbor(&old).unwrap().max_height, 2160);
    }

    #[test]
    fn live_notification_round_trips_and_sanitizes() {
        let live = NotificationLive {
            v: 1,
            progress: Some(72),
            max: Some(100),
            indeterminate: false,
            chip: Some("4 min".into()),
            segments: vec![
                LiveSegment {
                    length: 50,
                    color: Some(0xFF4C_AF50),
                },
                LiveSegment {
                    length: 50,
                    color: None,
                },
            ],
            points: vec![LivePoint {
                position: 50,
                color: Some(0xFFFF_C107),
            }],
            chronometer: true,
            countdown: true,
        };
        let mut n = notification();
        n.live = Some(live.clone());
        assert!(!format!("{live:?}").contains("4 min"));
        let env = Envelope::new(types::NOTIFY_POSTED, &n).unwrap();
        let back: Notification = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back.sanitized(), Some(n));

        // 未知 schema 版本或空的 live 元数据会干净地丢弃。
        assert!(
            NotificationLive {
                v: 2,
                ..live.clone()
            }
            .sanitized()
            .is_none()
        );
        assert!(NotificationLive::default().sanitized().is_none());

        // 不确定进度会清除确定的 progress/max；progress > max 截到 max。
        let ind = NotificationLive {
            v: 1,
            progress: Some(40),
            max: Some(100),
            indeterminate: true,
            ..Default::default()
        }
        .sanitized()
        .unwrap();
        assert_eq!(ind.progress, None);
        assert_eq!(ind.max, None);
        assert!(ind.indeterminate);

        let clamped = NotificationLive {
            v: 1,
            progress: Some(150),
            max: Some(100),
            chip: Some("  Arriving\nsoon  ".into()),
            segments: vec![
                LiveSegment {
                    length: 0,
                    color: None,
                },
                LiveSegment {
                    length: 100,
                    color: None,
                },
            ],
            countdown: true,
            chronometer: false,
            ..Default::default()
        }
        .sanitized()
        .unwrap();
        assert_eq!(clamped.progress, Some(100));
        assert_eq!(clamped.chip.as_deref(), Some("Arrivingsoon"));
        assert_eq!(
            clamped.segments,
            vec![LiveSegment {
                length: 100,
                color: None
            }]
        );
        assert!(!clamped.countdown);
    }

    #[test]
    fn task_notify_validates_round_trips_and_formats_duration() {
        let running = TaskNotify {
            id: "task-1234".into(),
            title: "cargo build --release".into(),
            active: true,
            elapsed_ms: 38_400,
            exit_code: None,
        };
        assert!(running.is_valid());
        assert!(!format!("{running:?}").contains("cargo build"));
        let env = Envelope::new(types::TASK_NOTIFY, &running).unwrap();
        let back: TaskNotify = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, running);

        let done = TaskNotify {
            id: "task-1234".into(),
            title: "cargo build --release".into(),
            active: false,
            elapsed_ms: 252_000,
            exit_code: Some(0),
        };
        assert!(done.is_valid());
        assert_eq!(done.clone().sanitized(), Some(done));

        // 活跃任务不能携带退出码。
        let dirty = TaskNotify {
            exit_code: Some(1),
            ..running.clone()
        };
        assert!(!dirty.is_valid());
        assert_eq!(dirty.sanitized().unwrap().exit_code, None);

        // 空白标题或非法 ID 会被拒绝。
        assert!(
            !TaskNotify {
                id: "".into(),
                ..running.clone()
            }
            .is_valid()
        );
        assert!(
            !TaskNotify {
                title: "   ".into(),
                ..running
            }
            .is_valid()
        );

        assert_eq!(TaskNotify::format_took(38_000), "Took 38s");
        assert_eq!(TaskNotify::format_took(252_000), "Took 4m 12s");
        assert_eq!(TaskNotify::format_took(3_840_000), "Took 1h 04m");
    }

    #[test]
    fn continuity_camera_messages_round_trip() {
        let req = CameraCaptureRequest {
            request_id: "req-1".into(),
            mode: CameraCaptureMode::Scan,
        };
        let env = Envelope::new(types::CAMERA_CAPTURE_REQUEST, &req).unwrap();
        let back: CameraCaptureRequest =
            Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, req);

        let ok = CameraCaptureOk {
            request_id: "req-1".into(),
        };
        let env_ok = Envelope::new(types::CAMERA_CAPTURE_OK, &ok).unwrap();
        let back_ok: CameraCaptureOk = Envelope::from_cbor(&env_ok.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(back_ok, ok);

        let cancel = CameraCaptureCancel {
            request_id: "req-1".into(),
            reason: Some("user dismissed".into()),
        };
        let env_cancel = Envelope::new(types::CAMERA_CAPTURE_CANCEL, &cancel).unwrap();
        let back_cancel: CameraCaptureCancel = Envelope::from_cbor(&env_cancel.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(back_cancel, cancel);

        let meta = CameraCaptureResultMeta {
            request_id: "req-1".into(),
            mode: CameraCaptureMode::Photo,
            file_name: "IMG_20260409.jpg".into(),
            mime: "image/jpeg".into(),
            size: 12345,
            width: 1920,
            height: 1080,
        };
        let env_meta = Envelope::new(continuity_camera::RESULT_META, &meta).unwrap();
        let back_meta: CameraCaptureResultMeta = Envelope::from_cbor(&env_meta.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(back_meta, meta);
    }

    #[test]
    fn clip_set_rich_text_validates_and_round_trips() {
        let plain = ClipSet {
            text: "Hello".into(),
            html: None,
            rtf: None,
            sensitive: false,
        };
        assert!(plain.is_valid());
        let env_plain = Envelope::new(types::CLIP_SET, &plain).unwrap();
        let debug_b = format!("{:?}", env_plain.body_value().unwrap());
        assert!(!debug_b.contains("html"));
        assert!(!debug_b.contains("rtf"));
        let back_plain: ClipSet = Envelope::from_cbor(&env_plain.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(back_plain, plain);

        let rich = ClipSet {
            text: "Hello world".into(),
            html: Some("<b>Hello</b> world".into()),
            rtf: Some(r"{\rtf1\ansi\b Hello\b0  world}".into()),
            sensitive: false,
        };
        assert!(rich.is_valid());
        assert!(!format!("{rich:?}").contains("Hello"));
        let env_rich = Envelope::new(types::CLIP_SET, &rich).unwrap();
        let back_rich: ClipSet = Envelope::from_cbor(&env_rich.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(back_rich, rich);

        let oversized = ClipSet {
            text: "a".repeat(CLIP_MAX_BYTES),
            html: Some("<b>a</b>".into()),
            rtf: None,
            sensitive: false,
        };
        assert!(!oversized.is_valid());

        let secret = ClipSet {
            text: "x".into(),
            html: None,
            rtf: None,
            sensitive: true,
        };
        let env_secret = Envelope::new(types::CLIP_SET, &secret).unwrap();
        let back_secret: ClipSet = Envelope::from_cbor(&env_secret.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert!(back_secret.sensitive);
    }

    #[test]
    fn touch_gestures_round_trip_by_name() {
        let input = RemoteInput::Gesture {
            gesture: TouchGesture::SwitcherNext,
        };
        assert!(input.is_valid());
        assert_eq!(format!("{input:?}"), "Gesture(SwitcherNext)");
        let env = Envelope::new(types::REMOTE_INPUT, &input).unwrap();
        let back: RemoteInput = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, input);
    }

    #[test]
    fn mirror_input_gamepad_round_trips_and_validates() {
        let gp = MirrorInput::Gamepad {
            buttons: 0x1001,
            lx: -12345,
            ly: 23456,
            rx: 0,
            ry: -32768,
            lt: 128,
            rt: 255,
        };
        assert!(gp.is_valid());
        assert_eq!(format!("{gp:?}"), "Gamepad(0x1001)");
        let env = mirror_input_envelope(&gp, mirror::SCREEN).unwrap();
        let back: MirrorInput = Envelope::from_cbor(&env.to_cbor()).unwrap().body().unwrap();
        assert_eq!(back, gp);

        let env_app = mirror_input_envelope(&gp, 2).unwrap();
        let back_app: MirrorInput = Envelope::from_cbor(&env_app.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(back_app, gp);
    }

    #[test]
    fn fuzz_all_message_bodies_cbor_and_json_10k() {
        fn next_u64(seed: &mut u64) -> u64 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed
        }

        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut buf = Vec::with_capacity(256);
        for i in 0..10_000usize {
            let len = (next_u64(&mut seed) as usize) % 192;
            buf.clear();
            for _ in 0..len {
                buf.push((next_u64(&mut seed) & 0xFF) as u8);
            }
            // 也混入结构化的 CBOR map 前缀，让更深的 serde 路径也跑到。
            if i % 2 == 1 && !buf.is_empty() {
                buf[0] = 0xA0 | ((buf[0] & 0x0F).min(8));
            }

            if let Ok(env) = Envelope::from_cbor(&buf) {
                let _ = format!("{env:?}");
                let _ = env.body::<Hello>().map(|m| format!("{m:?}"));
                let _ = env.body::<HelloUpdate>().map(|m| format!("{m:?}"));
                let _ = env.body::<DeviceInfo>().map(|m| m.sanitized());
                let _ = env.body::<ScreenShape>().map(|m| m.sanitized());
                let _ = env.body::<Battery>().map(|m| m.sanitized());
                let _ = env.body::<Notification>().map(|m| m.sanitized());
                let _ = env.body::<NotificationLive>().map(|m| m.sanitized());
                let _ = env
                    .body::<ClipSet>()
                    .map(|m| (m.is_valid(), format!("{m:?}")));
                let _ = env
                    .body::<MirrorInput>()
                    .map(|m| (m.is_valid(), format!("{m:?}")));
                let _ = env
                    .body::<TaskNotify>()
                    .map(|m| (m.is_valid(), m.sanitized()));
            }

            // 直接对消息体类型做 CBOR 反序列化 fuzz。
            macro_rules! try_decode {
                ($($ty:ty),+ $(,)?) => {{
                    $(
                        if let Ok(v) = ciborium::from_reader::<$ty, _>(buf.as_slice()) {
                            let _ = format!("{v:?}");
                        }
                    )+
                }};
            }

            match i % 6 {
                0 => try_decode!(
                    Hello,
                    HelloUpdate,
                    DeviceInfo,
                    ScreenShape,
                    Ping,
                    Battery,
                    Ring,
                    ErrorBody
                ),
                1 => try_decode!(
                    StreamHeader,
                    PairRequest,
                    PairAccept,
                    PairCommit,
                    PairNonce,
                    PairReveal
                ),
                2 => try_decode!(
                    Notification,
                    NotificationLive,
                    NotifySnapshot,
                    NotifyKey,
                    NotifyAction,
                    ClipSet
                ),
                3 => try_decode!(MediaPlayer, MediaState, MediaCommand, PcPower, PcWakeInfo),
                4 => try_decode!(
                    MirrorStart,
                    MirrorPower,
                    MirrorRotate,
                    MirrorSession,
                    MirrorResize,
                    PhoneApp,
                    PhoneApps,
                    AppManage,
                    AppsQuery,
                    MirrorInput
                ),
                _ => try_decode!(
                    MirrorConfig,
                    MirrorAudioConfig,
                    WebcamStart,
                    WebcamConfig,
                    CallState,
                    CallAction,
                    CallLog,
                    CallDial,
                    CallSims,
                    SmsThreads,
                    SmsMessages,
                    SmsSend,
                    ContactsListGet,
                    ContactsList,
                    PhotoNew,
                    PhotoAlbumsList,
                    PhotoListGet,
                    PhotoItems,
                    PhotoThumbsGet,
                    PhotoThumbsList,
                    PhotoGet,
                    LinkOpen,
                    TaskNotify,
                    CameraCaptureRequest,
                    CameraCaptureOk,
                    CameraCaptureCancel,
                    CameraCaptureResultMeta,
                ),
            }
        }
    }

    #[test]
    fn fuzz_screen_shape_decode_and_sanitize_10k() {
        fn next_u64(seed: &mut u64) -> u64 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed
        }
        fn next_f32(seed: &mut u64) -> f32 {
            let r = next_u64(seed);
            match r % 10 {
                0 => f32::from_bits(r as u32), // 包含 NaN、Inf、次正规数
                1 => 0.0,
                2 => -0.0,
                3 => 1.0,
                4 => -1.0,
                5 => ((r >> 8) as f32) / ((u64::MAX >> 8) as f32), // 0.0..=1.0
                6 => (((r >> 8) as f32) / ((u64::MAX >> 8) as f32)) * 6.0 - 0.5, // -0.5..=5.5
                _ => f32::from_bits((r >> 32) as u32),
            }
        }

        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        for i in 0..10_000usize {
            let v = if i % 5 == 0 {
                (next_u64(&mut seed) % 4) as u32
            } else {
                screen_limits::VERSION
            };
            let aspect = next_f32(&mut seed);
            let corners = (next_u64(&mut seed) & 1 == 0).then(|| ScreenCorners {
                tl: next_f32(&mut seed),
                tr: next_f32(&mut seed),
                br: next_f32(&mut seed),
                bl: next_f32(&mut seed),
            });
            let cutout_count = (next_u64(&mut seed) % 8) as usize;
            let mut cutouts = Vec::with_capacity(cutout_count);
            for _ in 0..cutout_count {
                cutouts.push(ScreenRect {
                    x: next_f32(&mut seed),
                    y: next_f32(&mut seed),
                    w: next_f32(&mut seed),
                    h: next_f32(&mut seed),
                });
            }
            let cutout_path = match i % 4 {
                0 => None,
                1 => Some("M 0.45 0.01 L 0.55 0.01 Z".to_owned()),
                2 => Some(format!(
                    "M {} {} L <script>",
                    next_f32(&mut seed),
                    next_f32(&mut seed)
                )),
                _ => {
                    let len = (next_u64(&mut seed) as usize) % 600;
                    let s: String = (0..len)
                        .map(|_| {
                            let b = (next_u64(&mut seed) & 0x7F) as u8;
                            b as char
                        })
                        .collect();
                    Some(s)
                }
            };

            let shape = ScreenShape {
                v,
                aspect,
                corners,
                cutouts,
                cutout_path,
            };
            if let Some(clean) = shape.sanitized() {
                assert_eq!(clean.v, screen_limits::VERSION);
                assert!(clean.aspect.is_finite());
                assert!(
                    (screen_limits::MIN_ASPECT..=screen_limits::MAX_ASPECT).contains(&clean.aspect)
                );
                if let Some(c) = clean.corners {
                    for r in [c.tl, c.tr, c.br, c.bl] {
                        assert!(
                            r.is_finite() && (0.0..=screen_limits::MAX_CORNER_RADIUS).contains(&r)
                        );
                    }
                }
                assert!(clean.cutouts.len() <= screen_limits::MAX_CUTOUTS);
                for rect in &clean.cutouts {
                    assert!(rect.x.is_finite() && (0.0..=1.0).contains(&rect.x));
                    assert!(rect.y.is_finite() && (0.0..=1.0).contains(&rect.y));
                    assert!(rect.w.is_finite() && rect.w > 0.0 && rect.x + rect.w <= 1.0002);
                    assert!(rect.h.is_finite() && rect.h > 0.0 && rect.y + rect.h <= 1.0002);
                }
                if let Some(ref path) = clean.cutout_path {
                    assert!(!path.is_empty() && path.len() <= screen_limits::MAX_CUTOUT_PATH_BYTES);
                }
                // 净化后的 ScreenShape 的幂等性与 CBOR 往返。
                let again = clean
                    .clone()
                    .sanitized()
                    .expect("sanitized shape stays valid");
                assert_eq!(clean, again);
                let mut cbor = Vec::new();
                ciborium::into_writer(&clean, &mut cbor).unwrap();
                let from_cbor: ScreenShape = ciborium::from_reader(cbor.as_slice()).unwrap();
                assert_eq!(from_cbor.sanitized().unwrap(), clean);
            }
        }
    }

    #[test]
    fn wake_relay_and_audio_pcm_cbor_roundtrip() {
        let req = WakeRelay {
            mac: [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff],
            broadcast: Some("192.168.1.255".into()),
        };
        let env = crate::Envelope::new(types::WAKE_RELAY, &req).unwrap();
        let decoded: WakeRelay = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(decoded, req);

        let frame = AudioPcmFrame {
            sample_rate: 48_000,
            channels: 2,
            pcm: vec![0x01, 0x02, 0x03, 0x04],
        };
        let env = crate::Envelope::new(types::AUDIO_PCM, &frame).unwrap();
        let decoded: AudioPcmFrame = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(decoded, frame);
    }

    #[test]
    fn mirror_config_display_is_optional_both_ways() {
        let config = MirrorConfig {
            codec: "h264".into(),
            width: 1920,
            height: 1080,
            session: 0,
            display: Some(2),
        };
        assert_eq!(MirrorConfig::from_cbor(&config.to_cbor()).unwrap(), config);
        // 旧 PC 的格式不指明屏幕。
        #[derive(Serialize)]
        struct Old {
            codec: String,
            width: u32,
            height: u32,
            session: u32,
        }
        let mut old = Vec::new();
        ciborium::into_writer(
            &Old {
                codec: "h264".into(),
                width: 1280,
                height: 720,
                session: 0,
            },
            &mut old,
        )
        .unwrap();
        assert_eq!(MirrorConfig::from_cbor(&old).unwrap().display, None);
        // 而省略它不会为它写入任何东西，与以前一样。
        let none = MirrorConfig {
            display: None,
            ..config
        };
        assert_eq!(none.to_cbor(), {
            let mut v = Vec::new();
            ciborium::into_writer(
                &Old {
                    codec: "h264".into(),
                    width: 1920,
                    height: 1080,
                    session: 0,
                },
                &mut v,
            )
            .unwrap();
            v
        });
    }

    #[test]
    fn mirror_stop_reason_is_optional_both_ways() {
        let stop = MirrorStop {
            session: 4,
            reason: Some("Error: Activity class does not exist.".into()),
        };
        assert!(stop.is_valid());
        let env = crate::Envelope::new(types::MIRROR_STOP, &stop).unwrap();
        let decoded: MirrorStop = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(decoded, stop);
        // 旧设备只读取会话。
        let old: MirrorSession = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(old, MirrorSession { session: 4 });
        // 而旧设备的 stop 没有 reason。
        let env = crate::Envelope::new(types::MIRROR_STOP, &MirrorSession { session: 2 }).unwrap();
        let decoded: MirrorStop = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(
            decoded,
            MirrorStop {
                session: 2,
                reason: None
            }
        );
        assert!(
            !MirrorStop {
                session: 0,
                reason: Some("x".repeat(MirrorStop::MAX_REASON + 1))
            }
            .is_valid()
        );
    }

    #[test]
    fn mirror_notices_carry_a_short_code() {
        let notice = MirrorNotice {
            session: 3,
            code: mirror::NOTICE_INPUT_BLOCKED.into(),
        };
        assert!(notice.is_valid());
        let env = crate::Envelope::new(types::MIRROR_NOTICE, &notice).unwrap();
        let decoded: MirrorNotice = crate::Envelope::from_cbor(&env.to_cbor())
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(decoded, notice);
        for code in [
            "",
            "Input_Blocked",
            "input blocked",
            &"a".repeat(33),
            "über",
        ] {
            assert!(
                !MirrorNotice {
                    session: 0,
                    code: code.into()
                }
                .is_valid(),
                "{code}"
            );
        }
    }

    #[test]
    fn crash_frames_travel_both_ways_with_0_1_6_devices() {
        // 0.1.6 设备的 DiagCrash，按原样。
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Old {
            sig: String,
            kind: String,
            location: String,
            message: String,
            version: String,
            at: u64,
        }
        let new = DiagCrash {
            sig: "0123456789ab".into(),
            kind: "exception".into(),
            location: "app.sglink.android.X.y".into(),
            message: "java.lang.IllegalStateException".into(),
            version: "0.1.7".into(),
            at: 5,
            frames: Some("app.sglink.android.X.y:12".into()),
            cause: Some("android.widget.Toast.<init>:3".into()),
            build: Some(10_700),
            memory: Some("max 256 MB, total 256 MB, free 0 MB".into()),
        };
        let wire = crate::Envelope::new(types::DIAG_PART, &new)
            .unwrap()
            .to_cbor();
        let env = crate::Envelope::from_cbor(&wire).unwrap();
        assert_eq!(env.body::<DiagCrash>().unwrap(), new);
        let old: Old = env.body().unwrap();
        assert_eq!(old.location, new.location);
        // 而来自 0.1.6 设备的：新字段保持为空。
        let from_old = Old {
            sig: new.sig.clone(),
            kind: new.kind.clone(),
            location: new.location.clone(),
            message: new.message.clone(),
            version: "0.1.6".into(),
            at: 5,
        };
        let wire = crate::Envelope::new(types::DIAG_PART, &from_old)
            .unwrap()
            .to_cbor();
        let read: DiagCrash = crate::Envelope::from_cbor(&wire).unwrap().body().unwrap();
        assert_eq!(
            (read.frames, read.cause, read.build, read.memory),
            (None, None, None, None)
        );
    }

    #[test]
    fn diag_parts_stay_within_limits() {
        let long = "x".repeat(500);
        let part = DiagPart {
            facts: DiagFacts {
                os: long.clone(),
                hardware: vec![long.clone(); 50],
                extra: vec![(long.clone(), long.clone()); 50],
                ..DiagFacts::default()
            },
            checks: vec![("a".into(), "ok".into()); 40],
            health: vec![
                DiagDay {
                    day: "2026-11-20".into(),
                    counts: vec![]
                };
                30
            ],
            crashes: vec![
                DiagCrash {
                    frames: Some(long.clone()),
                    cause: Some(long.clone()),
                    memory: Some(long.clone()),
                    ..DiagCrash::default()
                };
                9
            ],
            log: DiagLogState::Asking,
        }
        .sanitized();
        assert!(part.crashes.iter().all(|c| {
            c.frames.as_ref().is_some_and(|f| f.len() == diag::MAX_TEXT)
                && c.cause.as_ref().is_some_and(|f| f.len() == diag::MAX_TEXT)
                && c.memory.as_ref().is_some_and(|f| f.len() == diag::MAX_TEXT)
        }));
        assert_eq!(part.facts.os.chars().count(), diag::MAX_TEXT);
        assert_eq!(part.facts.hardware.len(), diag::MAX_ITEMS);
        assert!(
            part.facts
                .extra
                .iter()
                .all(|(n, v)| n.len() == diag::MAX_TEXT && v.len() == diag::MAX_TEXT)
        );
        assert_eq!(part.checks.len(), diag::MAX_ITEMS);
        assert_eq!(part.health.len(), diag::MAX_DAYS);
        assert_eq!(part.crashes.len(), diag::MAX_CRASHES);

        let log = DiagLog {
            ask: 7,
            declined: false,
            lines: vec!["line\nE forged".into(); 1000],
        }
        .sanitized();
        assert!(log.lines.len() <= diag::MAX_LOG_LINES);
        assert!(log.lines.iter().all(|l| !l.contains('\n')));
        assert!(log.lines.iter().map(|l| l.len() + 1).sum::<usize>() <= diag::MAX_LOG_BYTES);
    }

    #[test]
    fn diag_messages_round_trip_and_tolerate_newer_devices() {
        #[derive(Serialize)]
        struct Newer {
            facts: NewerFacts,
            log: &'static str,
            later: u32,
        }
        #[derive(Serialize)]
        struct NewerFacts {
            app_version: &'static str,
            future: u32,
        }
        let env = crate::Envelope::new(
            types::DIAG_PART,
            &Newer {
                facts: NewerFacts {
                    app_version: "0.1.6",
                    future: 1,
                },
                log: "something_new",
                later: 2,
            },
        )
        .unwrap();
        let part: DiagPart = env.body().unwrap();
        assert_eq!(part.facts.app_version, "0.1.6");
        assert_eq!(part.log, DiagLogState::Unknown);
        #[derive(Serialize)]
        struct Empty {}
        let ask: DiagAsk = crate::Envelope::new(types::DIAG_ASK, &Empty {})
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(
            ask,
            DiagAsk {
                log: false,
                just_now: false,
                nonce: 0
            }
        );
        let log = DiagLog {
            ask: 3,
            declined: true,
            lines: vec![],
        };
        let back: DiagLog = crate::Envelope::new(types::DIAG_LOG, &log)
            .unwrap()
            .body()
            .unwrap();
        assert_eq!(back, log);
    }

    #[test]
    fn link_test_messages_are_bounded_and_round_trip() {
        assert!(LinkTestAsk { ms: 2_000 }.is_valid());
        assert!(
            LinkTestAsk {
                ms: diag::LINK_TEST_MAX_MS
            }
            .is_valid()
        );
        assert!(!LinkTestAsk { ms: 0 }.is_valid());
        assert!(
            !LinkTestAsk {
                ms: diag::LINK_TEST_MAX_MS + 1
            }
            .is_valid()
        );
        let ask = LinkTestAsk { ms: 1_500 };
        let back: LinkTestAsk = crate::Envelope::new(types::DIAG_LINK_ASK, &ask)
            .unwrap()
            .expect_body(types::DIAG_LINK_ASK)
            .unwrap();
        assert_eq!(back, ask);
        let done = LinkTestDone { bytes: 42 << 20 };
        let back: LinkTestDone = crate::Envelope::new(types::DIAG_LINK_DONE, &done)
            .unwrap()
            .expect_body(types::DIAG_LINK_DONE)
            .unwrap();
        assert_eq!(back, done);
        let header = StreamHeader {
            svc: diag::SERVICE.into(),
            op: diag::OP_SINK.into(),
            v: diag::VERSION,
        };
        assert_ne!(header.op, diag::OP_SOURCE);
        assert!(diag::LINK_TEST.starts_with("diag."));
    }
}
