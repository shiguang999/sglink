// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(unsafe_code)] // This crate is the FFI boundary; unsafe is contained here.
//! SgLink C ABI.
//!
//! Native shells (Flutter desktop/Android, Java/Kotlin, ArkTS) call these
//! functions instead of linking Rust types. The transport is provided by the
//! shell through callbacks so Rust never assumes a networking stack here.
//!
//! ABI conventions: functions returning `i32` use `0` for success, `1` for
//! "would block / no data", and negative values for errors. Strings are
//! NUL-terminated UTF-8; byte buffers carry an explicit length.

use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use sglink_authz::{Scope, Ticket, TicketVerifier};
use sglink_identity::{DeviceId, DeviceKey};
use sglink_interconnect as _; // events exposed through the encode/decode ABI below
use sglink_proto::{MAX_FRAME_LEN, decode_frame, encode_frame};
use sglink_session::{
    HelloPayload, Session, SessionFrame, SessionState, StreamKind, Transport, TransportError,
};

const FFI_VERSION: &CStr = c"0.2.0";
const ERR_INVALID_ARG: i32 = -1;
const ERR_PROTOCOL: i32 = -2;
const ERR_STATE: i32 = -3;
const ERR_TRANSPORT: i32 = -5;

/// Send callback: 0 on success, negative on error.
pub type SglinkSendFn = unsafe extern "C" fn(user: *mut c_void, data: *const u8, len: usize) -> i32;

/// Receive callback: 0 = frame copied into `buf` with length in `out_len`,
/// 1 = no frame available (would block), negative = error.
pub type SglinkRecvFn =
    unsafe extern "C" fn(user: *mut c_void, buf: *mut u8, cap: usize, out_len: *mut usize) -> i32;

/// Transport callbacks provided by the native shell.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SglinkCallbacks {
    /// Opaque shell pointer passed back to callbacks.
    pub user: *mut c_void,
    /// Send one wire frame.
    pub send: Option<SglinkSendFn>,
    /// Receive one wire frame.
    pub recv: Option<SglinkRecvFn>,
}

impl std::fmt::Debug for SglinkCallbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SglinkCallbacks")
            .field("has_send", &self.send.is_some())
            .field("has_recv", &self.recv.is_some())
            .finish_non_exhaustive()
    }
}

/// Device handle.
#[derive(Debug)]
pub struct SglinkDevice {
    key: DeviceKey,
}

impl SglinkDevice {
    fn new() -> Self {
        Self {
            key: DeviceKey::generate(),
        }
    }
}

struct CallbackTransport {
    cb: SglinkCallbacks,
}

impl Transport for CallbackTransport {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        let send = self.cb.send.ok_or(TransportError::Framing)?;
        // SAFETY: callback and user pointer come from the shell; the slice is valid for the call.
        let rc = unsafe { send(self.cb.user, frame.as_ptr(), frame.len()) };
        if rc < 0 {
            Err(TransportError::Other(format!("send callback rc={rc}")))
        } else {
            Ok(())
        }
    }

    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        let recv = self.cb.recv.ok_or(TransportError::Framing)?;
        let mut buf = vec![0u8; MAX_FRAME_LEN];
        let mut out_len = 0usize;
        // SAFETY: buffer is valid for `cap` bytes; `out_len` is a valid out pointer.
        let rc = unsafe { recv(self.cb.user, buf.as_mut_ptr(), buf.len(), &mut out_len) };
        match rc {
            0 => {
                if out_len > buf.len() {
                    return Err(TransportError::Framing);
                }
                buf.truncate(out_len);
                Ok(Some(buf))
            }
            1 => Ok(None),
            other => Err(TransportError::Other(format!("recv callback rc={other}"))),
        }
    }
}

/// Session handle.
pub struct SglinkSession {
    inner: Session<CallbackTransport>,
}

impl std::fmt::Debug for SglinkSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SglinkSession")
            .field("state", &self.inner.state())
            .finish()
    }
}

/// Return the FFI version as a NUL-terminated string (static lifetime).
#[unsafe(no_mangle)]
pub extern "C" fn sglink_ffi_version() -> *const c_char {
    FFI_VERSION.as_ptr()
}

/// Create a new device identity. Free with [`sglink_device_destroy`].
#[unsafe(no_mangle)]
pub extern "C" fn sglink_device_create() -> *mut SglinkDevice {
    Box::into_raw(Box::new(SglinkDevice::new()))
}

/// Destroy a device handle. Passing NULL is a no-op.
#[unsafe(no_mangle)]
pub extern "C" fn sglink_device_destroy(device: *mut SglinkDevice) {
    if !device.is_null() {
        // SAFETY: pointer came from `sglink_device_create` and is freed once.
        unsafe { drop(Box::from_raw(device)) };
    }
}

/// Copy the 32-byte Ed25519 public key into `out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_device_public_key(
    device: *const SglinkDevice,
    out: *mut u8,
    out_len: usize,
) -> i32 {
    if device.is_null() || out.is_null() || out_len < 32 {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handle per the FFI contract; `out` has at least 32 bytes.
    let device = unsafe { &*device };
    let key = device.key.public_key_bytes();
    unsafe { ptr::copy_nonoverlapping(key.as_ptr(), out, 32) };
    0
}

/// Write the short device id as NUL-terminated hex into `out` (needs 33 bytes).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_device_id_hex(
    device: *const SglinkDevice,
    out: *mut c_char,
    out_len: usize,
) -> i32 {
    if device.is_null() || out.is_null() || out_len < 33 {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handle; buffer has at least 33 bytes.
    let device = unsafe { &*device };
    let mut hex = device.key.device_id().to_hex().into_bytes();
    hex.push(0);
    for (i, byte) in hex.iter().enumerate() {
        // SAFETY: bounds checked above.
        unsafe { *out.add(i) = *byte as c_char };
    }
    0
}

/// Create a session over shell-provided callbacks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_create(
    callbacks: *const SglinkCallbacks,
) -> *mut SglinkSession {
    if callbacks.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: caller passes a valid callbacks struct.
    let cb = unsafe { *callbacks };
    if cb.send.is_none() || cb.recv.is_none() {
        return ptr::null_mut();
    }
    let session = Session::new(CallbackTransport { cb });
    Box::into_raw(Box::new(SglinkSession { inner: session }))
}

/// Destroy a session handle.
#[unsafe(no_mangle)]
pub extern "C" fn sglink_session_destroy(session: *mut SglinkSession) {
    if !session.is_null() {
        // SAFETY: pointer came from `sglink_session_create`.
        unsafe { drop(Box::from_raw(session)) };
    }
}

/// Session state: 0 Init, 1 Handshaking, 2 Active, 3 Closed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_state(session: *const SglinkSession) -> i32 {
    if session.is_null() {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handle.
    let session = unsafe { &*session };
    match session.inner.state() {
        SessionState::Init => 0,
        SessionState::Handshaking => 1,
        SessionState::Active => 2,
        SessionState::Closed => 3,
    }
}

/// Send our HELLO. `caps_csv` is a comma-separated capability list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_send_hello(
    session: *mut SglinkSession,
    device_key: *const u8,
    caps_csv: *const c_char,
    device_name: *const c_char,
) -> i32 {
    if session.is_null() || device_key.is_null() {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handles/buffers per contract.
    let session = unsafe { &mut *session };
    let mut key = [0u8; 32];
    unsafe { ptr::copy_nonoverlapping(device_key, key.as_mut_ptr(), 32) };
    let caps = if caps_csv.is_null() {
        Vec::new()
    } else {
        // SAFETY: NUL-terminated string per contract.
        unsafe { CStr::from_ptr(caps_csv) }
            .to_string_lossy()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let name = if device_name.is_null() {
        String::new()
    } else {
        // SAFETY: NUL-terminated string per contract.
        unsafe { CStr::from_ptr(device_name) }
            .to_string_lossy()
            .into_owned()
    };
    let hello = HelloPayload::local(key, caps, name);
    match session.inner.send_hello(&hello) {
        Ok(()) => 0,
        Err(_) => ERR_STATE,
    }
}

/// Receive and accept the peer HELLO. Returns the negotiated version (>= 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_accept_hello(session: *mut SglinkSession) -> i32 {
    if session.is_null() {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handle.
    let session = unsafe { &mut *session };
    match session.inner.recv_envelope() {
        Ok(Some(envelope)) => match HelloPayload::from_envelope(&envelope) {
            Ok(hello) => match session.inner.accept_hello(&hello) {
                Ok(version) => version as i32,
                Err(_) => ERR_PROTOCOL,
            },
            Err(_) => ERR_PROTOCOL,
        },
        Ok(None) => 1,
        Err(_) => ERR_TRANSPORT,
    }
}

/// Activate the session after interactive host approval.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_accept_interactive(
    session: *mut SglinkSession,
    peer_id_hex: *const c_char,
    scope_bits: u32,
) -> i32 {
    if session.is_null() || peer_id_hex.is_null() {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handles; NUL-terminated string.
    let session = unsafe { &mut *session };
    let peer_hex = unsafe { CStr::from_ptr(peer_id_hex) }.to_string_lossy();
    let Ok(peer) = DeviceId::from_hex(&peer_hex) else {
        return ERR_INVALID_ARG;
    };
    let scope = Scope {
        view: scope_bits & 1 != 0,
        control: scope_bits & 2 != 0,
        files: scope_bits & 4 != 0,
        clipboard: scope_bits & 8 != 0,
        audio: scope_bits & 16 != 0,
    };
    match session.inner.accept_interactive(peer, scope) {
        Ok(_) => 0,
        Err(_) => ERR_STATE,
    }
}

/// Send a host-signed ticket (CBOR encoded) to the peer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_send_ticket(
    session: *mut SglinkSession,
    ticket_cbor: *const u8,
    ticket_len: usize,
) -> i32 {
    if session.is_null() || ticket_cbor.is_null() || ticket_len == 0 {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid buffers per contract.
    let session = unsafe { &mut *session };
    let bytes = unsafe { std::slice::from_raw_parts(ticket_cbor, ticket_len) };
    let Ok(ticket) = ciborium::from_reader::<Ticket, _>(bytes) else {
        return ERR_PROTOCOL;
    };
    match session.inner.send_ticket(&ticket) {
        Ok(()) => 0,
        Err(_) => ERR_STATE,
    }
}

/// Verify a ticket presented by the controller and activate the session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_accept_ticket(
    session: *mut SglinkSession,
    host_public_key: *const u8,
    peer_id_hex: *const c_char,
    now_unix: u64,
) -> i32 {
    if session.is_null() || host_public_key.is_null() || peer_id_hex.is_null() {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handles/buffers.
    let session = unsafe { &mut *session };
    let mut key = [0u8; 32];
    unsafe { ptr::copy_nonoverlapping(host_public_key, key.as_mut_ptr(), 32) };
    let peer_hex = unsafe { CStr::from_ptr(peer_id_hex) }.to_string_lossy();
    let Ok(peer) = DeviceId::from_hex(&peer_hex) else {
        return ERR_INVALID_ARG;
    };
    let Some(envelope) = (match session.inner.recv_envelope() {
        Ok(v) => v,
        Err(_) => return ERR_TRANSPORT,
    }) else {
        return 1;
    };
    if envelope.t != "auth" {
        return ERR_PROTOCOL;
    }
    let Ok(auth) = envelope.body::<sglink_session::AuthMessage>() else {
        return ERR_PROTOCOL;
    };
    let verifier = TicketVerifier::new(key);
    match session
        .inner
        .accept_ticket(&auth.ticket, &verifier, peer, now_unix)
    {
        Ok(_) => 0,
        Err(_) => ERR_PROTOCOL,
    }
}

/// Send one multiplexed frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_send_frame(
    session: *mut SglinkSession,
    stream: u32,
    flags: u32,
    data: *const u8,
    data_len: usize,
) -> i32 {
    if session.is_null() || (data.is_null() && data_len > 0) {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handles/buffers.
    let session = unsafe { &mut *session };
    let Some(kind) = stream_from_u32(stream) else {
        return ERR_INVALID_ARG;
    };
    let payload = if data_len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(data, data_len) }.to_vec()
    };
    let frame = SessionFrame {
        stream: kind,
        flags: flags as u8,
        payload,
    };
    match session.inner.send(frame) {
        Ok(()) => 0,
        Err(_) => ERR_STATE,
    }
}

/// Receive one multiplexed frame into `out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_recv_frame(
    session: *mut SglinkSession,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
    out_stream: *mut u32,
    out_flags: *mut u32,
) -> i32 {
    if session.is_null()
        || out.is_null()
        || out_len.is_null()
        || out_stream.is_null()
        || out_flags.is_null()
    {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handles/out pointers.
    let session = unsafe { &mut *session };
    match session.inner.recv() {
        Ok(Some(frame)) => {
            if frame.payload.len() > cap {
                return -4;
            }
            unsafe {
                ptr::copy_nonoverlapping(frame.payload.as_ptr(), out, frame.payload.len());
                *out_len = frame.payload.len();
                *out_stream = frame.stream as u32;
                *out_flags = frame.flags as u32;
            }
            0
        }
        Ok(None) => 1,
        Err(_) => ERR_TRANSPORT,
    }
}

/// Next request id for control messages.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_session_next_request_id(session: *mut SglinkSession) -> u64 {
    if session.is_null() {
        return 0;
    }
    // SAFETY: valid handle.
    unsafe { &mut *session }.inner.next_request_id()
}

/// Encode a HELLO wire frame (for shells that manage handshake transport themselves).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_encode_hello(
    device_key: *const u8,
    caps_csv: *const c_char,
    device_name: *const c_char,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> i32 {
    if device_key.is_null() || out.is_null() || out_len.is_null() {
        return ERR_INVALID_ARG;
    }
    let mut key = [0u8; 32];
    unsafe { ptr::copy_nonoverlapping(device_key, key.as_mut_ptr(), 32) };
    let caps = if caps_csv.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(caps_csv) }
            .to_string_lossy()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let name = if device_name.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(device_name) }
            .to_string_lossy()
            .into_owned()
    };
    let hello = HelloPayload::local(key, caps, name);
    let Ok(envelope) = hello.to_envelope() else {
        return ERR_PROTOCOL;
    };
    let mut body = Vec::new();
    if ciborium::into_writer(&envelope, &mut body).is_err() {
        return ERR_PROTOCOL;
    }
    let Ok(wire) = encode_frame(&body) else {
        return ERR_PROTOCOL;
    };
    if wire.len() > cap {
        return -4;
    }
    unsafe {
        ptr::copy_nonoverlapping(wire.as_ptr(), out, wire.len());
        *out_len = wire.len();
    }
    0
}

/// Decode a received wire frame into a HELLO payload (returns 0 on success).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_decode_hello(
    data: *const u8,
    data_len: usize,
    out_protocol: *mut u32,
    out_min_protocol: *mut u32,
    out_device_key: *mut u8,
    out_caps_csv: *mut c_char,
    caps_cap: usize,
    out_name: *mut c_char,
    name_cap: usize,
) -> i32 {
    if data.is_null()
        || out_protocol.is_null()
        || out_min_protocol.is_null()
        || out_device_key.is_null()
    {
        return ERR_INVALID_ARG;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, data_len) };
    let Ok(Some((body, _))) = decode_frame(bytes) else {
        return ERR_PROTOCOL;
    };
    let Ok(envelope) = ciborium::from_reader::<sglink_proto::Envelope, _>(body) else {
        return ERR_PROTOCOL;
    };
    let Ok(hello) = HelloPayload::from_envelope(&envelope) else {
        return ERR_PROTOCOL;
    };
    unsafe {
        *out_protocol = hello.protocol;
        *out_min_protocol = hello.min_protocol;
        ptr::copy_nonoverlapping(hello.device_key.as_ptr(), out_device_key, 32);
    }
    if !out_caps_csv.is_null() && caps_cap > 0 {
        copy_cstr(&hello.capabilities.join(","), out_caps_csv, caps_cap);
    }
    if !out_name.is_null() && name_cap > 0 {
        copy_cstr(&hello.device_name, out_name, name_cap);
    }
    0
}

fn copy_cstr(text: &str, out: *mut c_char, cap: usize) {
    let bytes = text.as_bytes();
    let n = bytes.len().min(cap.saturating_sub(1));
    // SAFETY: caller guarantees `out` has at least `cap` bytes.
    unsafe {
        for (i, byte) in bytes.iter().take(n).enumerate() {
            *out.add(i) = *byte as c_char;
        }
        *out.add(n) = 0;
    }
}

fn stream_from_u32(value: u32) -> Option<StreamKind> {
    match value {
        0 => Some(StreamKind::Ctrl),
        1 => Some(StreamKind::Input),
        2 => Some(StreamKind::Clipboard),
        3 => Some(StreamKind::Files),
        4 => Some(StreamKind::Notify),
        5 => Some(StreamKind::Audio),
        6 => Some(StreamKind::Screen),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Harness {
        sent: Vec<Vec<u8>>,
        incoming: VecDeque<Vec<u8>>,
    }

    unsafe extern "C" fn test_send(user: *mut c_void, data: *const u8, len: usize) -> i32 {
        let harness = unsafe { &mut *(user as *mut Harness) };
        let bytes = unsafe { std::slice::from_raw_parts(data, len) };
        harness.sent.push(bytes.to_vec());
        0
    }

    unsafe extern "C" fn test_recv(
        user: *mut c_void,
        buf: *mut u8,
        cap: usize,
        out_len: *mut usize,
    ) -> i32 {
        let harness = unsafe { &mut *(user as *mut Harness) };
        let Some(frame) = harness.incoming.pop_front() else {
            return 1;
        };
        if frame.len() > cap {
            return -1;
        }
        unsafe {
            ptr::copy_nonoverlapping(frame.as_ptr(), buf, frame.len());
            *out_len = frame.len();
        }
        0
    }

    fn callbacks(harness: &mut Harness) -> SglinkCallbacks {
        SglinkCallbacks {
            user: harness as *mut Harness as *mut c_void,
            send: Some(test_send),
            recv: Some(test_recv),
        }
    }

    fn remote_hello_frame(key: [u8; 32]) -> Vec<u8> {
        let hello = HelloPayload::local(key, vec!["host".into()], "peer");
        let envelope = hello.to_envelope().unwrap();
        let mut body = Vec::new();
        ciborium::into_writer(&envelope, &mut body).unwrap();
        encode_frame(&body).unwrap()
    }

    #[test]
    fn version_device_roundtrip() {
        let v = unsafe { CStr::from_ptr(sglink_ffi_version()) };
        assert!(!v.to_bytes().is_empty());
        let device = sglink_device_create();
        let mut key = [0u8; 32];
        assert_eq!(
            unsafe { sglink_device_public_key(device, key.as_mut_ptr(), key.len()) },
            0
        );
        sglink_device_destroy(device);
    }

    #[test]
    fn session_handshake_and_frame_roundtrip() {
        let mut harness = Harness::default();
        let cb = callbacks(&mut harness);
        let session = unsafe { sglink_session_create(&cb) };
        assert!(!session.is_null());

        let device_key = DeviceKey::from_seed([21u8; 32]).public_key_bytes();
        let caps = c"host,screen";
        assert_eq!(
            unsafe {
                sglink_session_send_hello(
                    session,
                    device_key.as_ptr(),
                    caps.as_ptr(),
                    c"host".as_ptr(),
                )
            },
            0
        );
        assert_eq!(unsafe { sglink_session_state(session) }, 1);

        harness.incoming.push_back(remote_hello_frame(
            DeviceKey::from_seed([22u8; 32]).public_key_bytes(),
        ));
        let version = unsafe { sglink_session_accept_hello(session) };
        assert!(version >= 0);

        let peer = DeviceKey::from_seed([22u8; 32]).device_id().to_hex();
        let peer_c = std::ffi::CString::new(peer).unwrap();
        assert_eq!(
            unsafe { sglink_session_accept_interactive(session, peer_c.as_ptr(), 1) },
            0
        );
        assert_eq!(unsafe { sglink_session_state(session) }, 2);

        let payload = b"hello-frame";
        assert_eq!(
            unsafe { sglink_session_send_frame(session, 2, 0, payload.as_ptr(), payload.len()) },
            0
        );
        assert_eq!(harness.sent.len(), 2); // hello + frame

        let frame = SessionFrame::new(StreamKind::Clipboard, b"incoming".to_vec());
        let mut body = Vec::new();
        ciborium::into_writer(&frame, &mut body).unwrap();
        harness.incoming.push_back(encode_frame(&body).unwrap());
        let mut out = [0u8; 64];
        let mut out_len = 0usize;
        let mut out_stream = 0u32;
        let mut out_flags = 0u32;
        assert_eq!(
            unsafe {
                sglink_session_recv_frame(
                    session,
                    out.as_mut_ptr(),
                    out.len(),
                    &mut out_len,
                    &mut out_stream,
                    &mut out_flags,
                )
            },
            0
        );
        assert_eq!(&out[..out_len], b"incoming");
        assert_eq!(out_stream, StreamKind::Clipboard as u32);

        sglink_session_destroy(session);
    }

    #[test]
    fn null_arguments_are_rejected() {
        assert_eq!(unsafe { sglink_session_create(ptr::null()) } as usize, 0);
        assert!(unsafe { sglink_session_state(ptr::null()) } < 0);
    }
}

// ---------------------------------------------------------------------------
// Identity persistence & ticket issuing (added in M1.2)
// ---------------------------------------------------------------------------

/// Rebuild a device from a persisted 32-byte seed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_device_from_seed(seed: *const u8) -> *mut SglinkDevice {
    if seed.is_null() {
        return ptr::null_mut();
    }
    let mut bytes = [0u8; 32];
    // SAFETY: caller passes a 32-byte seed buffer.
    unsafe { ptr::copy_nonoverlapping(seed, bytes.as_mut_ptr(), 32) };
    Box::into_raw(Box::new(SglinkDevice {
        key: DeviceKey::from_seed(bytes),
    }))
}

/// Export the device seed (32 bytes) so the shell can persist it in OS secure storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_device_seed(
    device: *const SglinkDevice,
    out: *mut u8,
    out_len: usize,
) -> i32 {
    if device.is_null() || out.is_null() || out_len < 32 {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handle/buffer per contract.
    let device = unsafe { &*device };
    let seed = device.key.seed();
    unsafe { ptr::copy_nonoverlapping(seed.as_ptr(), out, 32) };
    0
}

/// Sign `message` with the device key; `out_sig` must hold 64 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_device_sign(
    device: *const SglinkDevice,
    message: *const u8,
    message_len: usize,
    out_sig: *mut u8,
    out_sig_len: usize,
) -> i32 {
    if device.is_null()
        || out_sig.is_null()
        || out_sig_len < 64
        || (message.is_null() && message_len > 0)
    {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handle/buffers per contract.
    let device = unsafe { &*device };
    let msg = if message_len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(message, message_len) }.to_vec()
    };
    let signature = device.key.sign(&msg);
    unsafe { ptr::copy_nonoverlapping(signature.as_ptr(), out_sig, 64) };
    0
}

/// Issue a host-signed, time-limited ticket (CBOR), for sharing access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_ticket_issue(
    device: *const SglinkDevice,
    peer_id_hex: *const c_char,
    scope_bits: u32,
    ttl_seconds: u32,
    label: *const c_char,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
    out_ticket_id_hex: *mut c_char,
    id_cap: usize,
) -> i32 {
    if device.is_null() || peer_id_hex.is_null() || out.is_null() || out_len.is_null() {
        return ERR_INVALID_ARG;
    }
    // SAFETY: valid handles per contract.
    let device = unsafe { &*device };
    let peer_hex = unsafe { CStr::from_ptr(peer_id_hex) }.to_string_lossy();
    let Ok(peer) = DeviceId::from_hex(&peer_hex) else {
        return ERR_INVALID_ARG;
    };
    let label_text = if label.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(label) }
            .to_string_lossy()
            .into_owned()
    };
    let scope = Scope {
        view: scope_bits & 1 != 0,
        control: scope_bits & 2 != 0,
        files: scope_bits & 4 != 0,
        clipboard: scope_bits & 8 != 0,
        audio: scope_bits & 16 != 0,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let ttl = u64::from(ttl_seconds.max(1)).min(86_400);
    let mut ticket_id = [0u8; 16];
    let mut nonce = [0u8; 16];
    {
        use rand::RngCore;
        let mut rng = rand::rng();
        rng.fill_bytes(&mut ticket_id);
        rng.fill_bytes(&mut nonce);
    }
    let signer = sglink_authz::TicketSigner::new(DeviceKey::from_seed(device.key.seed()));
    let Ok(ticket) = signer.issue(peer, scope, ticket_id, nonce, now, now + ttl, label_text) else {
        return ERR_PROTOCOL;
    };
    let mut cbor = Vec::new();
    if ciborium::into_writer(&ticket, &mut cbor).is_err() {
        return ERR_PROTOCOL;
    }
    if cbor.len() > cap {
        return -4;
    }
    unsafe {
        ptr::copy_nonoverlapping(cbor.as_ptr(), out, cbor.len());
        *out_len = cbor.len();
    }
    if !out_ticket_id_hex.is_null() && id_cap > 0 {
        copy_cstr(
            &data_encoding::HEXLOWER.encode(&ticket_id),
            out_ticket_id_hex,
            id_cap,
        );
    }
    0
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn seed_roundtrip_and_signature() {
        let seed = [7u8; 32];
        let device = unsafe { sglink_device_from_seed(seed.as_ptr()) };
        assert!(!device.is_null());
        let mut exported = [0u8; 32];
        assert_eq!(
            unsafe { sglink_device_seed(device, exported.as_mut_ptr(), 32) },
            0
        );
        assert_eq!(exported, seed);

        let msg = b"sign-me";
        let mut sig = [0u8; 64];
        assert_eq!(
            unsafe {
                sglink_device_sign(device, msg.as_ptr(), msg.len(), sig.as_mut_ptr(), sig.len())
            },
            0
        );
        let public_key = DeviceKey::from_seed(seed).public_key_bytes();
        sglink_identity::verify(&public_key, msg, &sig).expect("valid signature");
        sglink_device_destroy(device);
    }

    #[test]
    fn ticket_issue_produces_verifiable_ticket() {
        let seed = [9u8; 32];
        let device = unsafe { sglink_device_from_seed(seed.as_ptr()) };
        let peer = DeviceKey::from_seed([10u8; 32]).device_id();
        let peer_c = std::ffi::CString::new(peer.to_hex()).unwrap();
        let label = c"test";
        let mut out = vec![0u8; 4096];
        let mut out_len = 0usize;
        let mut id_buf = [0i8; 33];
        let rc = unsafe {
            sglink_ticket_issue(
                device,
                peer_c.as_ptr(),
                1 | 2,
                600,
                label.as_ptr(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
                id_buf.as_mut_ptr(),
                id_buf.len(),
            )
        };
        assert_eq!(rc, 0);
        assert!(out_len > 0);
        let ticket: Ticket = ciborium::from_reader(&out[..out_len]).expect("ticket cbor");
        let host_key = DeviceKey::from_seed(seed).public_key_bytes();
        let verifier = TicketVerifier::new(host_key);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        verifier
            .verify(&ticket, peer, now)
            .expect("ticket verifies");
        sglink_device_destroy(device);
    }
}

// ---------------------------------------------------------------------------
// Interconnect events (M1.3): clipboard text encode/decode for shell channels
// ---------------------------------------------------------------------------

/// Encode a clipboard-text interconnect event into CBOR.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_encode_clipboard(
    text: *const c_char,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> i32 {
    if text.is_null() || out.is_null() || out_len.is_null() {
        return ERR_INVALID_ARG;
    }
    // SAFETY: NUL-terminated string and valid output buffer per contract.
    let value = unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned();
    let event = sglink_interconnect::InterconnectEvent::ClipboardText(value);
    let mut cbor = Vec::new();
    if ciborium::into_writer(&event, &mut cbor).is_err() {
        return ERR_PROTOCOL;
    }
    if cbor.len() > cap {
        return -4;
    }
    unsafe {
        ptr::copy_nonoverlapping(cbor.as_ptr(), out, cbor.len());
        *out_len = cbor.len();
    }
    0
}

/// Decode a clipboard-text interconnect event; writes UTF-8 text plus NUL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_decode_clipboard(
    data: *const u8,
    data_len: usize,
    out_text: *mut c_char,
    text_cap: usize,
) -> i32 {
    if data.is_null() || out_text.is_null() || text_cap == 0 {
        return ERR_INVALID_ARG;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, data_len) };
    let Ok(event) = ciborium::from_reader::<sglink_interconnect::InterconnectEvent, _>(bytes)
    else {
        return ERR_PROTOCOL;
    };
    let sglink_interconnect::InterconnectEvent::ClipboardText(text) = event else {
        return ERR_PROTOCOL;
    };
    copy_cstr(&text, out_text, text_cap);
    0
}

#[cfg(test)]
mod interconnect_tests {
    use super::*;

    #[test]
    fn clipboard_event_roundtrip() {
        let text = std::ffi::CString::new("剪贴板 roundtrip").unwrap();
        let mut out = vec![0u8; 512];
        let mut out_len = 0usize;
        let rc = unsafe {
            sglink_interconnect_encode_clipboard(
                text.as_ptr(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc, 0);
        let mut decoded = vec![0i8; 256];
        let rc = unsafe {
            sglink_interconnect_decode_clipboard(
                out.as_ptr(),
                out_len,
                decoded.as_mut_ptr(),
                decoded.len(),
            )
        };
        assert_eq!(rc, 0);
        let s = unsafe { CStr::from_ptr(decoded.as_ptr()) }
            .to_str()
            .unwrap();
        assert_eq!(s, "剪贴板 roundtrip");
    }
}

// ---------------------------------------------------------------------------
// Interconnect events (M1.4): file offer & notification encode/decode
// ---------------------------------------------------------------------------

/// Encode a file-offer interconnect event into CBOR.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_encode_file_offer(
    name: *const c_char,
    size: u64,
    blake3_hex: *const c_char,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> i32 {
    if name.is_null() || out.is_null() || out_len.is_null() {
        return ERR_INVALID_ARG;
    }
    let name = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    let hash = if blake3_hex.is_null() {
        None
    } else {
        Some(
            unsafe { CStr::from_ptr(blake3_hex) }
                .to_string_lossy()
                .into_owned(),
        )
    };
    let event = sglink_interconnect::InterconnectEvent::FileOffer(sglink_interconnect::FileOffer {
        name,
        size,
        blake3: hash,
    });
    let mut cbor = Vec::new();
    if ciborium::into_writer(&event, &mut cbor).is_err() {
        return ERR_PROTOCOL;
    }
    if cbor.len() > cap {
        return -4;
    }
    unsafe {
        ptr::copy_nonoverlapping(cbor.as_ptr(), out, cbor.len());
        *out_len = cbor.len();
    }
    0
}

/// Decode a file-offer event: name and hash are copied as NUL-terminated text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_decode_file_offer(
    data: *const u8,
    data_len: usize,
    out_name: *mut c_char,
    name_cap: usize,
    out_size: *mut u64,
    out_hash: *mut c_char,
    hash_cap: usize,
) -> i32 {
    if data.is_null() || out_name.is_null() || out_size.is_null() || name_cap == 0 {
        return ERR_INVALID_ARG;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, data_len) };
    let Ok(event) = ciborium::from_reader::<sglink_interconnect::InterconnectEvent, _>(bytes)
    else {
        return ERR_PROTOCOL;
    };
    let sglink_interconnect::InterconnectEvent::FileOffer(offer) = event else {
        return ERR_PROTOCOL;
    };
    copy_cstr(&offer.name, out_name, name_cap);
    unsafe { *out_size = offer.size };
    if !out_hash.is_null() && hash_cap > 0 {
        copy_cstr(offer.blake3.as_deref().unwrap_or(""), out_hash, hash_cap);
    }
    0
}

/// Encode a notification event into CBOR.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_encode_notification(
    app: *const c_char,
    title: *const c_char,
    body: *const c_char,
    posted_at_ms: u64,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> i32 {
    if app.is_null() || out.is_null() || out_len.is_null() {
        return ERR_INVALID_ARG;
    }
    let text = |ptr: *const c_char| -> String {
        if ptr.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    };
    let event = sglink_interconnect::InterconnectEvent::Notification(
        sglink_interconnect::NotificationEvent {
            app: text(app),
            title: text(title),
            body: text(body),
            posted_at_ms,
        },
    );
    let mut cbor = Vec::new();
    if ciborium::into_writer(&event, &mut cbor).is_err() {
        return ERR_PROTOCOL;
    }
    if cbor.len() > cap {
        return -4;
    }
    unsafe {
        ptr::copy_nonoverlapping(cbor.as_ptr(), out, cbor.len());
        *out_len = cbor.len();
    }
    0
}

#[cfg(test)]
mod file_event_tests {
    use super::*;

    #[test]
    fn file_offer_roundtrip() {
        let name = c"report.pdf";
        let hash = c"abcdef0123456789";
        let mut out = vec![0u8; 512];
        let mut out_len = 0usize;
        let rc = unsafe {
            sglink_interconnect_encode_file_offer(
                name.as_ptr(),
                4096,
                hash.as_ptr(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc, 0);
        let mut decoded_name = vec![0i8; 256];
        let mut decoded_hash = vec![0i8; 128];
        let mut size = 0u64;
        let rc = unsafe {
            sglink_interconnect_decode_file_offer(
                out.as_ptr(),
                out_len,
                decoded_name.as_mut_ptr(),
                decoded_name.len(),
                &mut size,
                decoded_hash.as_mut_ptr(),
                decoded_hash.len(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(size, 4096);
        assert_eq!(
            unsafe { CStr::from_ptr(decoded_name.as_ptr()) }
                .to_str()
                .unwrap(),
            "report.pdf"
        );
        assert_eq!(
            unsafe { CStr::from_ptr(decoded_hash.as_ptr()) }
                .to_str()
                .unwrap(),
            "abcdef0123456789"
        );
    }

    #[test]
    fn notification_encode_is_not_clipboard() {
        let app = c"wechat";
        let title = c"title";
        let body = c"body";
        let mut out = vec![0u8; 512];
        let mut out_len = 0usize;
        let rc = unsafe {
            sglink_interconnect_encode_notification(
                app.as_ptr(),
                title.as_ptr(),
                body.as_ptr(),
                1234,
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc, 0);
        let event =
            ciborium::from_reader::<sglink_interconnect::InterconnectEvent, _>(&out[..out_len])
                .unwrap();
        assert!(matches!(
            event,
            sglink_interconnect::InterconnectEvent::Notification(_)
        ));
    }
}

// ---------------------------------------------------------------------------
// Ticket verification (M1.5): host-side accept/deny with scope + ticket id
// ---------------------------------------------------------------------------

/// Verify a CBOR ticket against the host public key and peer device id.
///
/// On success returns 0 and writes scope bits (bit0 view, bit1 control,
/// bit2 files, bit3 clipboard, bit4 audio), expiry and the ticket id hex.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_ticket_verify(
    host_public_key: *const u8,
    ticket_cbor: *const u8,
    ticket_len: usize,
    peer_id_hex: *const c_char,
    now_unix: u64,
    out_scope_bits: *mut u32,
    out_expires_at: *mut u64,
    out_ticket_id_hex: *mut c_char,
    id_cap: usize,
) -> i32 {
    if host_public_key.is_null()
        || ticket_cbor.is_null()
        || ticket_len == 0
        || peer_id_hex.is_null()
        || out_scope_bits.is_null()
        || out_expires_at.is_null()
    {
        return ERR_INVALID_ARG;
    }
    let mut key = [0u8; 32];
    unsafe { ptr::copy_nonoverlapping(host_public_key, key.as_mut_ptr(), 32) };
    let peer_hex = unsafe { CStr::from_ptr(peer_id_hex) }.to_string_lossy();
    let Ok(peer) = DeviceId::from_hex(&peer_hex) else {
        return ERR_INVALID_ARG;
    };
    let bytes = unsafe { std::slice::from_raw_parts(ticket_cbor, ticket_len) };
    let Ok(ticket) = ciborium::from_reader::<Ticket, _>(bytes) else {
        return ERR_PROTOCOL;
    };
    let verifier = TicketVerifier::new(key);
    let Ok(grant) = verifier.verify(&ticket, peer, now_unix) else {
        return ERR_PROTOCOL;
    };
    let mut bits = 0u32;
    if grant.scope.view {
        bits |= 1;
    }
    if grant.scope.control {
        bits |= 2;
    }
    if grant.scope.files {
        bits |= 4;
    }
    if grant.scope.clipboard {
        bits |= 8;
    }
    if grant.scope.audio {
        bits |= 16;
    }
    unsafe {
        *out_scope_bits = bits;
        *out_expires_at = ticket.body.expires_at;
    }
    if !out_ticket_id_hex.is_null() && id_cap > 0 {
        copy_cstr(
            &data_encoding::HEXLOWER.encode(&ticket.body.ticket_id),
            out_ticket_id_hex,
            id_cap,
        );
    }
    0
}

#[cfg(test)]
mod ticket_verify_tests {
    use super::*;

    #[test]
    fn verify_ticket_abi_roundtrip() {
        let host = DeviceKey::from_seed([51u8; 32]);
        let peer = DeviceKey::from_seed([52u8; 32]);
        let signer = sglink_authz::TicketSigner::new(DeviceKey::from_seed([51u8; 32]));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let scope = Scope {
            view: true,
            control: true,
            files: false,
            clipboard: true,
            audio: false,
        };
        let ticket = signer
            .issue(
                peer.device_id(),
                scope,
                [7u8; 16],
                [8u8; 16],
                now - 10,
                now + 300,
                "verify",
            )
            .unwrap();
        let mut cbor = Vec::new();
        ciborium::into_writer(&ticket, &mut cbor).unwrap();
        let peer_hex = std::ffi::CString::new(peer.device_id().to_hex()).unwrap();
        let mut bits = 0u32;
        let mut expires = 0u64;
        let mut id = [0i8; 33];
        let rc = unsafe {
            sglink_ticket_verify(
                host.public_key_bytes().as_ptr(),
                cbor.as_ptr(),
                cbor.len(),
                peer_hex.as_ptr(),
                now,
                &mut bits,
                &mut expires,
                id.as_mut_ptr(),
                id.len(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(bits, 1 | 2 | 8);
        assert_eq!(expires, now + 300);
        assert_eq!(
            unsafe { CStr::from_ptr(id.as_ptr()) }
                .to_str()
                .unwrap()
                .len(),
            32
        );

        // Wrong peer is rejected.
        let stranger =
            std::ffi::CString::new(DeviceKey::from_seed([53u8; 32]).device_id().to_hex()).unwrap();
        let rc = unsafe {
            sglink_ticket_verify(
                host.public_key_bytes().as_ptr(),
                cbor.as_ptr(),
                cbor.len(),
                stranger.as_ptr(),
                now,
                &mut bits,
                &mut expires,
                id.as_mut_ptr(),
                id.len(),
            )
        };
        assert_eq!(rc, ERR_PROTOCOL);
    }
}

/// Verify a CBOR ticket against the host public key using the ticket's own
/// `peer` field (bearer-ticket mode for session admission).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_ticket_verify_bearer(
    host_public_key: *const u8,
    ticket_cbor: *const u8,
    ticket_len: usize,
    now_unix: u64,
    out_scope_bits: *mut u32,
    out_expires_at: *mut u64,
    out_ticket_id_hex: *mut c_char,
    id_cap: usize,
    out_peer_id_hex: *mut c_char,
    peer_cap: usize,
) -> i32 {
    if host_public_key.is_null()
        || ticket_cbor.is_null()
        || ticket_len == 0
        || out_scope_bits.is_null()
        || out_expires_at.is_null()
    {
        return ERR_INVALID_ARG;
    }
    let mut key = [0u8; 32];
    unsafe { ptr::copy_nonoverlapping(host_public_key, key.as_mut_ptr(), 32) };
    let bytes = unsafe { std::slice::from_raw_parts(ticket_cbor, ticket_len) };
    let Ok(ticket) = ciborium::from_reader::<Ticket, _>(bytes) else {
        return ERR_PROTOCOL;
    };
    let verifier = TicketVerifier::new(key);
    let Ok(grant) = verifier.verify(&ticket, ticket.body.peer, now_unix) else {
        return ERR_PROTOCOL;
    };
    let mut bits = 0u32;
    if grant.scope.view {
        bits |= 1;
    }
    if grant.scope.control {
        bits |= 2;
    }
    if grant.scope.files {
        bits |= 4;
    }
    if grant.scope.clipboard {
        bits |= 8;
    }
    if grant.scope.audio {
        bits |= 16;
    }
    unsafe {
        *out_scope_bits = bits;
        *out_expires_at = ticket.body.expires_at;
    }
    if !out_ticket_id_hex.is_null() && id_cap > 0 {
        copy_cstr(
            &data_encoding::HEXLOWER.encode(&ticket.body.ticket_id),
            out_ticket_id_hex,
            id_cap,
        );
    }
    if !out_peer_id_hex.is_null() && peer_cap > 0 {
        copy_cstr(&ticket.body.peer.to_hex(), out_peer_id_hex, peer_cap);
    }
    0
}

#[cfg(test)]
mod bearer_ticket_tests {
    use super::*;

    #[test]
    fn bearer_ticket_verification() {
        let host = DeviceKey::from_seed([71u8; 32]);
        let peer = DeviceKey::from_seed([72u8; 32]);
        let signer = sglink_authz::TicketSigner::new(DeviceKey::from_seed([71u8; 32]));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let ticket = signer
            .issue(
                peer.device_id(),
                Scope {
                    view: true,
                    control: true,
                    files: false,
                    clipboard: false,
                    audio: false,
                },
                [5u8; 16],
                [6u8; 16],
                now,
                now + 60,
                "bearer",
            )
            .unwrap();
        let mut cbor = Vec::new();
        ciborium::into_writer(&ticket, &mut cbor).unwrap();
        let mut bits = 0u32;
        let mut expires = 0u64;
        let mut id = [0i8; 33];
        let mut peer_hex = [0i8; 33];
        let rc = unsafe {
            sglink_ticket_verify_bearer(
                host.public_key_bytes().as_ptr(),
                cbor.as_ptr(),
                cbor.len(),
                now,
                &mut bits,
                &mut expires,
                id.as_mut_ptr(),
                id.len(),
                peer_hex.as_mut_ptr(),
                peer_hex.len(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(bits, 3);
        assert_eq!(
            unsafe { CStr::from_ptr(peer_hex.as_ptr()) }
                .to_str()
                .unwrap(),
            peer.device_id().to_hex()
        );
    }
}

// ---------------------------------------------------------------------------
// Interconnect handshake & discovery ABI (PC <-> phone)
// ---------------------------------------------------------------------------

fn settings_bits(settings: sglink_interconnect::InterconnectSettings) -> u32 {
    let mut bits = 0;
    if settings.clipboard {
        bits |= 1;
    }
    if settings.files {
        bits |= 2;
    }
    if settings.notifications {
        bits |= 4;
    }
    if settings.messages {
        bits |= 8;
    }
    if settings.calls {
        bits |= 16;
    }
    if settings.photos {
        bits |= 32;
    }
    if settings.camera {
        bits |= 64;
    }
    bits
}

fn phone_bits(phone: sglink_interconnect::PhoneCapabilities) -> u32 {
    let mut bits = 0;
    if phone.notifications {
        bits |= 1 << 0;
    }
    if phone.clipboard {
        bits |= 1 << 1;
    }
    if phone.files {
        bits |= 1 << 2;
    }
    if phone.sms {
        bits |= 1 << 3;
    }
    if phone.calls {
        bits |= 1 << 4;
    }
    if phone.contacts {
        bits |= 1 << 5;
    }
    if phone.photos {
        bits |= 1 << 6;
    }
    if phone.camera {
        bits |= 1 << 7;
    }
    if phone.media_control {
        bits |= 1 << 8;
    }
    if phone.remote_input {
        bits |= 1 << 9;
    }
    if phone.find_phone {
        bits |= 1 << 10;
    }
    if phone.battery {
        bits |= 1 << 11;
    }
    if phone.connectivity {
        bits |= 1 << 12;
    }
    bits
}

/// Encode an interconnect hello as CBOR.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_encode_hello(
    role: u32,
    device_id_hex: *const c_char,
    name: *const c_char,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> i32 {
    if device_id_hex.is_null() || out.is_null() || out_len.is_null() {
        return ERR_INVALID_ARG;
    }
    let role = if role == 0 {
        sglink_interconnect::LinkRole::Pc
    } else {
        sglink_interconnect::LinkRole::Phone
    };
    let device_id = unsafe { CStr::from_ptr(device_id_hex) }
        .to_string_lossy()
        .into_owned();
    let name = if name.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
    };
    let hello = sglink_interconnect::InterconnectHello::new(role, device_id, name);
    copy_cbor(&hello, out, cap, out_len)
}

/// Decode an interconnect hello; writes role (0=pc,1=phone), device id/name and capability bits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_decode_hello(
    data: *const u8,
    data_len: usize,
    out_role: *mut u32,
    out_device_id_hex: *mut c_char,
    device_cap: usize,
    out_name: *mut c_char,
    name_cap: usize,
    out_settings_bits: *mut u32,
    out_phone_bits: *mut u32,
) -> i32 {
    if data.is_null() || out_role.is_null() || out_device_id_hex.is_null() {
        return ERR_INVALID_ARG;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, data_len) };
    let Ok(hello) = ciborium::from_reader::<sglink_interconnect::InterconnectHello, _>(bytes)
    else {
        return ERR_PROTOCOL;
    };
    let role = match hello.role {
        sglink_interconnect::LinkRole::Pc => 0u32,
        sglink_interconnect::LinkRole::Phone => 1u32,
    };
    unsafe { *out_role = role };
    copy_cstr(&hello.device_id, out_device_id_hex, device_cap);
    if !out_name.is_null() && name_cap > 0 {
        copy_cstr(&hello.name, out_name, name_cap);
    }
    if !out_settings_bits.is_null() {
        unsafe { *out_settings_bits = settings_bits(hello.settings) };
    }
    if !out_phone_bits.is_null() {
        unsafe { *out_phone_bits = phone_bits(hello.phone) };
    }
    0
}

/// Encode a LAN discovery announcement as CBOR.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_encode_discovery(
    role: u32,
    device_id_hex: *const c_char,
    name: *const c_char,
    port: u16,
    out: *mut u8,
    cap: usize,
    out_len: *mut usize,
) -> i32 {
    if device_id_hex.is_null() || out.is_null() || out_len.is_null() {
        return ERR_INVALID_ARG;
    }
    let role = if role == 0 {
        sglink_interconnect::LinkRole::Pc
    } else {
        sglink_interconnect::LinkRole::Phone
    };
    let device_id = unsafe { CStr::from_ptr(device_id_hex) }
        .to_string_lossy()
        .into_owned();
    let name = if name.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
    };
    let announce = sglink_interconnect::DiscoveryAnnouncement::new(role, device_id, name, port);
    copy_cbor(&announce, out, cap, out_len)
}

/// Decode a LAN discovery announcement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_interconnect_decode_discovery(
    data: *const u8,
    data_len: usize,
    out_role: *mut u32,
    out_device_id_hex: *mut c_char,
    device_cap: usize,
    out_name: *mut c_char,
    name_cap: usize,
    out_port: *mut u16,
) -> i32 {
    if data.is_null() || out_role.is_null() || out_device_id_hex.is_null() || out_port.is_null() {
        return ERR_INVALID_ARG;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, data_len) };
    let Ok(announce) =
        ciborium::from_reader::<sglink_interconnect::DiscoveryAnnouncement, _>(bytes)
    else {
        return ERR_PROTOCOL;
    };
    if !announce.is_compatible() {
        return ERR_PROTOCOL;
    }
    unsafe {
        *out_role = match announce.role {
            sglink_interconnect::LinkRole::Pc => 0,
            sglink_interconnect::LinkRole::Phone => 1,
        };
        *out_port = announce.port;
    }
    copy_cstr(&announce.device_id, out_device_id_hex, device_cap);
    if !out_name.is_null() && name_cap > 0 {
        copy_cstr(&announce.name, out_name, name_cap);
    }
    0
}

fn copy_cbor<T: serde::Serialize>(value: &T, out: *mut u8, cap: usize, out_len: *mut usize) -> i32 {
    let mut cbor = Vec::new();
    if ciborium::into_writer(value, &mut cbor).is_err() {
        return ERR_PROTOCOL;
    }
    if cbor.len() > cap {
        return -4;
    }
    unsafe {
        ptr::copy_nonoverlapping(cbor.as_ptr(), out, cbor.len());
        *out_len = cbor.len();
    }
    0
}

#[cfg(test)]
mod interconnect_hello_tests {
    use super::*;

    #[test]
    fn hello_abi_roundtrip() {
        let device = c"00112233445566778899aabbccddeeff";
        let name = c"pixel";
        let mut buf = vec![0u8; 1024];
        let mut len = 0usize;
        assert_eq!(
            unsafe {
                sglink_interconnect_encode_hello(
                    1,
                    device.as_ptr(),
                    name.as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            0
        );
        let mut role = 9u32;
        let mut id = vec![0i8; 64];
        let mut decoded_name = vec![0i8; 64];
        let mut settings = 0u32;
        let mut phone = 0u32;
        assert_eq!(
            unsafe {
                sglink_interconnect_decode_hello(
                    buf.as_ptr(),
                    len,
                    &mut role,
                    id.as_mut_ptr(),
                    id.len(),
                    decoded_name.as_mut_ptr(),
                    decoded_name.len(),
                    &mut settings,
                    &mut phone,
                )
            },
            0
        );
        assert_eq!(role, 1);
        assert_eq!(
            unsafe { CStr::from_ptr(id.as_ptr()) }.to_str().unwrap(),
            "00112233445566778899aabbccddeeff"
        );
        assert_eq!(
            unsafe { CStr::from_ptr(decoded_name.as_ptr()) }
                .to_str()
                .unwrap(),
            "pixel"
        );
        assert!(settings != 0 && phone != 0);
    }

    #[test]
    fn discovery_abi_roundtrip() {
        let device = c"00112233445566778899aabbccddeeff";
        let name = c"desk";
        let mut buf = vec![0u8; 1024];
        let mut len = 0usize;
        assert_eq!(
            unsafe {
                sglink_interconnect_encode_discovery(
                    0,
                    device.as_ptr(),
                    name.as_ptr(),
                    19176,
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut len,
                )
            },
            0
        );
        let mut role = 9u32;
        let mut port = 0u16;
        let mut id = vec![0i8; 64];
        let mut decoded_name = vec![0i8; 64];
        assert_eq!(
            unsafe {
                sglink_interconnect_decode_discovery(
                    buf.as_ptr(),
                    len,
                    &mut role,
                    id.as_mut_ptr(),
                    id.len(),
                    decoded_name.as_mut_ptr(),
                    decoded_name.len(),
                    &mut port,
                )
            },
            0
        );
        assert_eq!(role, 0);
        assert_eq!(port, 19176);
        assert_eq!(
            unsafe { CStr::from_ptr(id.as_ptr()) }.to_str().unwrap(),
            "00112233445566778899aabbccddeeff"
        );
    }
}

// ---------------------------------------------------------------------------
// Interconnect link over a caller-owned socket fd (PC / Android shells)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod link_abi {
    use std::fs::File;
    use std::mem::ManuallyDrop;
    use std::os::fd::FromRawFd;

    use sglink_interconnect::channel::{
        ChannelError, ChatMessage, InputEvent, Link, LinkMessage, MediaPacket, read_message,
        send_chat, send_input, send_media, write_message,
    };
    use sglink_interconnect::{InterconnectEvent, InterconnectHello, LinkRole, NotificationEvent};

    use std::ffi::c_char;

    use super::{CStr, ERR_INVALID_ARG, ERR_PROTOCOL, copy_cstr};

    fn file_from_fd(fd: i32) -> Option<ManuallyDrop<File>> {
        if fd < 0 {
            return None;
        }
        // SAFETY: caller guarantees the fd stays open for the duration of the call.
        Some(ManuallyDrop::new(unsafe { File::from_raw_fd(fd) }))
    }

    /// Perform the PC-side link handshake on an already-connected socket fd.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_handshake(
        fd: i32,
        role: u32,
        device_id_hex: *const c_char,
        name: *const c_char,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if device_id_hex.is_null() {
            return ERR_INVALID_ARG;
        }
        let role = if role == 0 {
            LinkRole::Pc
        } else {
            LinkRole::Phone
        };
        let device_id = unsafe { CStr::from_ptr(device_id_hex) }
            .to_string_lossy()
            .into_owned();
        let name = if name.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned()
        };
        let hello = InterconnectHello::new(role, device_id, name);
        match Link::handshake(&mut *file, &hello) {
            Ok(_) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// Responder-side handshake (read peer hello, then send ours) on a connected fd.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_handshake_responder(
        fd: i32,
        role: u32,
        device_id_hex: *const c_char,
        name: *const c_char,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if device_id_hex.is_null() {
            return ERR_INVALID_ARG;
        }
        let role = if role == 0 {
            LinkRole::Pc
        } else {
            LinkRole::Phone
        };
        let device_id = unsafe { CStr::from_ptr(device_id_hex) }
            .to_string_lossy()
            .into_owned();
        let name = if name.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned()
        };
        let hello = InterconnectHello::new(role, device_id, name);
        match Link::handshake_responder(&mut *file, &hello) {
            Ok(_) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// 发送一帧镜像媒体数据（H.264 Annex-B）。
    /// 发送一条聊天消息（纯文本）。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_chat(
        fd: i32,
        sender: *const c_char,
        body: *const c_char,
        sent_at_ms: u64,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if body.is_null() {
            return ERR_INVALID_ARG;
        }
        let text = |ptr: *const c_char| -> String {
            if ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        let message = ChatMessage::new(text(sender), text(body), sent_at_ms);
        match send_chat(&mut *file, &message) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// 发送一条反向控制输入事件（kind: 0=Tap 1=Swipe 2=Key）。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_input(
        fd: i32,
        kind: u32,
        a: f32,
        b: f32,
        c: f32,
        d: f32,
        extra: u64,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        let event = match kind {
            0 => InputEvent::Tap { x: a, y: b },
            1 => InputEvent::Swipe {
                from_x: a,
                from_y: b,
                to_x: c,
                to_y: d,
                duration_ms: extra as u32,
            },
            2 => InputEvent::Key {
                code: a as u32,
                down: b > 0.0,
            },
            _ => return ERR_INVALID_ARG,
        };
        match send_input(&mut *file, &event) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_media(
        fd: i32,
        codec: u32,
        flags: u32,
        width: u16,
        height: u16,
        pts_ms: u64,
        payload: *const u8,
        payload_len: usize,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if payload.is_null() || payload_len == 0 {
            return ERR_INVALID_ARG;
        }
        let bytes = unsafe { std::slice::from_raw_parts(payload, payload_len) };
        let packet = MediaPacket {
            codec: codec as u8,
            flags: flags as u8,
            width,
            height,
            pts_ms,
            payload: bytes.to_vec(),
        };
        match send_media(&mut *file, &packet) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_clipboard(fd: i32, text: *const c_char) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if text.is_null() {
            return ERR_INVALID_ARG;
        }
        let value = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        match write_message(
            &mut *file,
            &LinkMessage::Event(InterconnectEvent::ClipboardText(value)),
        ) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// Send a notification event on a link fd.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_notification(
        fd: i32,
        app: *const c_char,
        title: *const c_char,
        body: *const c_char,
        posted_at_ms: u64,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if app.is_null() {
            return ERR_INVALID_ARG;
        }
        let text = |ptr: *const c_char| -> String {
            if ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        let event = InterconnectEvent::Notification(NotificationEvent {
            app: text(app),
            title: text(title),
            body: text(body),
            posted_at_ms,
        });
        match write_message(&mut *file, &LinkMessage::Event(event)) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// Send a battery event on a link fd.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_battery(
        fd: i32,
        level_percent: u32,
        charging: u32,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        let event = InterconnectEvent::Battery {
            level_percent: level_percent.min(100) as u8,
            charging: charging != 0,
        };
        match write_message(&mut *file, &LinkMessage::Event(event)) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// Poll one event from a non-blocking link fd.
    ///
    /// Returns 0 with kind filled, 1 when no frame is ready, negative on error.
    /// kind: 0 clipboard, 1 notification, 2 battery, 3 other.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_poll(
        fd: i32,
        out_kind: *mut u32,
        out_text: *mut c_char,
        text_cap: usize,
        out_number: *mut i32,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if out_kind.is_null() || out_text.is_null() || text_cap == 0 {
            return ERR_INVALID_ARG;
        }
        match read_message(&mut *file) {
            Ok(Some(LinkMessage::Event(event))) => {
                let (kind, text, number) = match event {
                    InterconnectEvent::ClipboardText(text) => (0u32, text, 0),
                    InterconnectEvent::Notification(n) => {
                        (1u32, format!("{}: {} - {}", n.app, n.title, n.body), 0)
                    }
                    InterconnectEvent::Battery {
                        level_percent,
                        charging,
                    } => (
                        2u32,
                        String::new(),
                        if charging {
                            level_percent as i32
                        } else {
                            -(level_percent as i32)
                        },
                    ),
                    other => (3u32, format!("{other:?}"), 0),
                };
                unsafe {
                    *out_kind = kind;
                    if !out_number.is_null() {
                        *out_number = number;
                    }
                }
                copy_cstr(&text, out_text, text_cap);
                0
            }
            Ok(Some(LinkMessage::Input(event))) => {
                unsafe {
                    *out_kind = 5;
                    if !out_number.is_null() {
                        *out_number = 0;
                    }
                }
                copy_cstr(&format!("{event:?}"), out_text, text_cap);
                0
            }
            Ok(Some(LinkMessage::Chat(message))) => {
                unsafe {
                    *out_kind = 4; // 聊天消息
                    if !out_number.is_null() {
                        *out_number = 0;
                    }
                }
                copy_cstr(
                    &format!("{}|{}", message.sender, message.body),
                    out_text,
                    text_cap,
                );
                0
            }
            Ok(Some(LinkMessage::Media(_))) => 1, // 媒体帧由镜像通道单独消费
            Ok(Some(_)) => 1,
            Ok(None) => 2, // peer closed the link
            Err(ChannelError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => 1,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }
}

#[cfg(unix)]
mod link_file_abi {
    use std::ffi::{CStr, c_char};
    use std::fs::File;
    use std::mem::ManuallyDrop;
    use std::os::fd::FromRawFd;

    use sglink_interconnect::channel::{ChannelError, receive_file, send_file_raw};

    use super::{ERR_INVALID_ARG, ERR_PROTOCOL, copy_cstr};

    fn file_from_fd(fd: i32) -> Option<ManuallyDrop<File>> {
        if fd < 0 {
            return None;
        }
        // SAFETY: caller guarantees the fd stays open for the call duration.
        Some(ManuallyDrop::new(unsafe { File::from_raw_fd(fd) }))
    }

    /// Send a local file over an established link fd (blocking).
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_file(fd: i32, path: *const c_char) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if path.is_null() {
            return ERR_INVALID_ARG;
        }
        let path = unsafe { CStr::from_ptr(path) }
            .to_string_lossy()
            .into_owned();
        match send_file_raw(&mut *file, std::path::Path::new(&path), 1) {
            Ok(_) => 0,
            Err(ChannelError::NotPermitted) => -3,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// Receive one file from an established link fd into `save_dir` (blocking).
    ///
    /// On success writes the saved path (NUL-terminated) and returns 0.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_recv_file(
        fd: i32,
        save_dir: *const c_char,
        out_path: *mut c_char,
        path_cap: usize,
        out_size: *mut u64,
    ) -> i32 {
        let Some(mut file) = file_from_fd(fd) else {
            return ERR_INVALID_ARG;
        };
        if save_dir.is_null() || out_path.is_null() || path_cap == 0 {
            return ERR_INVALID_ARG;
        }
        let dir = unsafe { CStr::from_ptr(save_dir) }
            .to_string_lossy()
            .into_owned();
        match receive_file(&mut *file, std::path::Path::new(&dir)) {
            Ok((path, size)) => {
                copy_cstr(&path.to_string_lossy(), out_path, path_cap);
                if !out_size.is_null() {
                    unsafe { *out_size = size };
                }
                0
            }
            Err(ChannelError::Closed) => 1,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }
}

#[cfg(unix)]
mod link_open_abi {
    use std::ffi::{CStr, c_char};
    use std::io::Write;
    use std::net::TcpStream;
    use std::os::fd::IntoRawFd;

    use sglink_interconnect::channel::{ChannelError, Link};
    use sglink_interconnect::{InterconnectHello, LinkRole};

    use super::{ERR_INVALID_ARG, ERR_PROTOCOL};

    /// 经中继连接对端：连接中继 → 声明房间 → 互联握手，返回可用 fd（失败返回负错误码）。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_open_relay(
        relay_address: *const c_char,
        room: *const c_char,
        device_id_hex: *const c_char,
        name: *const c_char,
    ) -> i32 {
        if relay_address.is_null() || room.is_null() || device_id_hex.is_null() {
            return ERR_INVALID_ARG;
        }
        let address = unsafe { CStr::from_ptr(relay_address) }
            .to_string_lossy()
            .into_owned();
        let room = unsafe { CStr::from_ptr(room) }
            .to_string_lossy()
            .into_owned();
        let device_id = unsafe { CStr::from_ptr(device_id_hex) }
            .to_string_lossy()
            .into_owned();
        let name = if name.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned()
        };

        let mut stream = match TcpStream::connect(&address) {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("sglink_link_open_relay connect failed: {error}");
                return -4;
            }
        };
        let _ = stream.set_nodelay(true);
        if stream
            .write_all(format!("SGLINK-JOIN {room}\n").as_bytes())
            .is_err()
        {
            return -5;
        }
        let hello = InterconnectHello::new(LinkRole::Phone, device_id.as_str(), name.as_str());
        match Link::handshake(&mut stream, &hello) {
            Ok(_) => {}
            Err(ChannelError::Protocol(_)) => return ERR_PROTOCOL,
            Err(_) => return -5,
        }
        std::os::fd::IntoRawFd::into_raw_fd(stream)
    }

    /// Connect to `host:port`; returns a socket fd (caller owns it) or negative on error.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_open(host: *const c_char, port: u16) -> i32 {
        if host.is_null() {
            return ERR_INVALID_ARG;
        }
        let host = unsafe { CStr::from_ptr(host) }
            .to_string_lossy()
            .into_owned();
        match TcpStream::connect((host.as_str(), port)) {
            Ok(stream) => stream.into_raw_fd(),
            Err(err) => {
                eprintln!("sglink_link_open failed: {err}");
                -5
            }
        }
    }

    /// Close a socket fd opened by `sglink_link_open`.
    #[unsafe(no_mangle)]
    pub extern "C" fn sglink_link_close(fd: i32) -> i32 {
        if fd < 0 {
            return ERR_INVALID_ARG;
        }
        // SAFETY: fd came from `sglink_link_open` (or dup) and is closed once.
        unsafe { libc_close(fd) }
    }

    unsafe fn libc_close(fd: i32) -> i32 {
        // Avoid a libc dependency: `File::from_raw_fd` closes on drop.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        drop(file);
        0
    }

    use std::os::fd::FromRawFd;
}

// ---------------------------------------------------------------------------
// QUIC link ABI (id-based registry; used by shells that want QUIC instead of TCP)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod quic_abi {
    use std::collections::HashMap;
    use std::ffi::{CStr, c_char};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{LazyLock, Mutex};

    use sglink_interconnect::channel::{Inbound, Link};
    use sglink_interconnect::{
        InterconnectEvent, InterconnectHello, LinkRole, NotificationEvent, PhoneCapabilities,
    };
    use sglink_transport::{
        QuicStream, accept, client_endpoint, connect, handshake_initiator, handshake_responder,
        server_endpoint,
    };

    use super::{ERR_INVALID_ARG, ERR_PROTOCOL, copy_cstr};

    struct QuicLink {
        stream: QuicStream,
        link: Link,
    }

    fn links() -> &'static Mutex<HashMap<u32, QuicLink>> {
        static LINKS: LazyLock<Mutex<HashMap<u32, QuicLink>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        &LINKS
    }

    fn next_id() -> u32 {
        static NEXT: AtomicU32 = AtomicU32::new(1000);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn with_link<R>(id: i32, f: impl FnOnce(&mut QuicLink) -> R, fallback: R) -> R {
        if id <= 0 {
            return fallback;
        }
        let mut guard = links().lock().expect("quic registry");
        match guard.get_mut(&(id as u32)) {
            Some(link) => f(link),
            None => fallback,
        }
    }

    /// Open a QUIC connection to `host:port`; returns a link id (>0) or negative.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_quic_open(host: *const c_char, port: u16) -> i32 {
        if host.is_null() {
            return ERR_INVALID_ARG;
        }
        let host = unsafe { CStr::from_ptr(host) }
            .to_string_lossy()
            .into_owned();
        let addr: SocketAddr = match format!("{host}:{port}").parse() {
            Ok(addr) => addr,
            Err(_) => return ERR_INVALID_ARG,
        };
        let endpoint = match client_endpoint() {
            Ok(endpoint) => endpoint,
            Err(_) => return -6,
        };
        match connect(&endpoint, addr) {
            Ok((_connection, stream)) => {
                let id = next_id();
                // 占位 link：握手成功后替换（握手需要 &mut stream 与 hello）。
                let placeholder = Link::handshake_view_for_registry();
                links().lock().expect("quic registry").insert(
                    id,
                    QuicLink {
                        stream,
                        link: placeholder,
                    },
                );
                id as i32
            }
            Err(_) => -7,
        }
    }

    /// Handshake over an opened QUIC link (role 0=PC, 1=phone).
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_quic_handshake(
        id: i32,
        role: u32,
        device_id_hex: *const c_char,
        name: *const c_char,
    ) -> i32 {
        if device_id_hex.is_null() {
            return ERR_INVALID_ARG;
        }
        let role = if role == 0 {
            LinkRole::Pc
        } else {
            LinkRole::Phone
        };
        let device_id = unsafe { CStr::from_ptr(device_id_hex) }
            .to_string_lossy()
            .into_owned();
        let name = if name.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned()
        };
        let mut hello = InterconnectHello::new(role, device_id, name);
        hello.phone = PhoneCapabilities::android();
        with_link(
            id,
            |entry| match handshake_initiator(&mut entry.stream, &hello) {
                Ok(link) => {
                    entry.link = link;
                    0
                }
                Err(_) => -2,
            },
            -1,
        )
    }

    fn send(id: i32, event: InterconnectEvent) -> i32 {
        with_link(
            id,
            |entry| match entry.link.send_event(&mut entry.stream, &event) {
                Ok(()) => 0,
                Err(_) => -2,
            },
            -1,
        )
    }

    /// Send clipboard text over QUIC.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_quic_send_clipboard(id: i32, text: *const c_char) -> i32 {
        if text.is_null() {
            return ERR_INVALID_ARG;
        }
        let value = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        send(id, InterconnectEvent::ClipboardText(value))
    }

    /// Send battery state over QUIC.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_quic_send_battery(id: i32, level: u32, charging: u32) -> i32 {
        send(
            id,
            InterconnectEvent::Battery {
                level_percent: level.min(100) as u8,
                charging: charging != 0,
            },
        )
    }

    /// Send a notification over QUIC.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_quic_send_notification(
        id: i32,
        app: *const c_char,
        title: *const c_char,
        body: *const c_char,
        posted_at_ms: u64,
    ) -> i32 {
        if app.is_null() {
            return ERR_INVALID_ARG;
        }
        let text = |ptr: *const c_char| -> String {
            if ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        send(
            id,
            InterconnectEvent::Notification(NotificationEvent {
                app: text(app),
                title: text(title),
                body: text(body),
                posted_at_ms,
            }),
        )
    }

    /// Poll one inbound item over QUIC.
    ///
    /// Returns 0 (event or file, see out_kind), 1 (nothing available), negative on error.
    /// out_kind: 0 clipboard, 1 notification, 2 battery, 3 other, 4 file.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_quic_poll(
        id: i32,
        out_kind: *mut u32,
        out_text: *mut c_char,
        text_cap: usize,
        out_number: *mut i32,
    ) -> i32 {
        if out_kind.is_null() || out_text.is_null() || text_cap == 0 {
            return ERR_INVALID_ARG;
        }
        with_link(
            id,
            |entry| {
                let save_dir = std::env::temp_dir().join("sglink-quic-abi");
                match sglink_interconnect::channel::receive_inbound(
                    &mut entry.stream,
                    Some(&save_dir),
                ) {
                    Ok(Some(Inbound::Media(_))) => 1, // QUIC ABI 暂不消费媒体帧
                    Ok(Some(Inbound::Input(event))) => {
                        unsafe {
                            *out_kind = 5;
                            if !out_number.is_null() {
                                *out_number = 0;
                            }
                        }
                        copy_cstr(&format!("{event:?}"), out_text, text_cap);
                        0
                    }
                    Ok(Some(Inbound::Chat(message))) => {
                        unsafe {
                            *out_kind = 3;
                            if !out_number.is_null() {
                                *out_number = 0;
                            }
                        }
                        copy_cstr(
                            &format!("{}: {}", message.sender, message.body),
                            out_text,
                            text_cap,
                        );
                        0
                    }
                    Ok(Some(Inbound::Event(event))) => {
                        let (kind, text, number) = match event {
                            InterconnectEvent::ClipboardText(value) => (0u32, value, 0),
                            InterconnectEvent::Notification(n) => {
                                (1u32, format!("{}: {} - {}", n.app, n.title, n.body), 0)
                            }
                            InterconnectEvent::Battery {
                                level_percent,
                                charging,
                            } => (
                                2u32,
                                String::new(),
                                if charging {
                                    level_percent as i32
                                } else {
                                    -(level_percent as i32)
                                },
                            ),
                            other => (3u32, format!("{other:?}"), 0),
                        };
                        unsafe {
                            *out_kind = kind;
                            if !out_number.is_null() {
                                *out_number = number;
                            }
                        }
                        copy_cstr(&text, out_text, text_cap);
                        0
                    }
                    Ok(Some(Inbound::File { path, size, .. })) => {
                        unsafe { *out_kind = 4 };
                        if !out_number.is_null() {
                            unsafe { *out_number = size as i32 };
                        }
                        copy_cstr(&path.to_string_lossy(), out_text, text_cap);
                        0
                    }
                    Ok(None) => 1,
                    Err(_) => 1,
                }
            },
            -1,
        )
    }

    /// Listener side: accept one QUIC peer and handshake as responder.
    ///
    /// Returns a link id (>0) or negative. `port` 0 is invalid.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_quic_accept(
        port: u16,
        role: u32,
        device_id_hex: *const c_char,
        name: *const c_char,
    ) -> i32 {
        if device_id_hex.is_null() || port == 0 {
            return ERR_INVALID_ARG;
        }
        let role = if role == 0 {
            LinkRole::Pc
        } else {
            LinkRole::Phone
        };
        let device_id = unsafe { CStr::from_ptr(device_id_hex) }
            .to_string_lossy()
            .into_owned();
        let name = if name.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned()
        };
        let endpoint = match server_endpoint(SocketAddr::from(([0, 0, 0, 0], port))) {
            Ok(endpoint) => endpoint,
            Err(_) => return -5,
        };
        let hello = InterconnectHello::new(role, device_id, name);
        match accept(&endpoint) {
            Ok((_connection, mut stream)) => match handshake_responder(&mut stream, &hello) {
                Ok(link) => {
                    let id = next_id();
                    links()
                        .lock()
                        .expect("quic registry")
                        .insert(id, QuicLink { stream, link });
                    id as i32
                }
                Err(_) => ERR_PROTOCOL,
            },
            Err(_) => -5,
        }
    }

    /// Close a QUIC link id.
    #[unsafe(no_mangle)]
    pub extern "C" fn sglink_quic_close(id: i32) -> i32 {
        if id <= 0 {
            return ERR_INVALID_ARG;
        }
        links().lock().expect("quic registry").remove(&(id as u32));
        0
    }
}

#[cfg(all(test, unix))]
mod quic_abi_tests {
    use std::ffi::CStr;
    use std::thread;

    use super::quic_abi::{
        sglink_quic_accept, sglink_quic_close, sglink_quic_handshake, sglink_quic_open,
        sglink_quic_poll, sglink_quic_send_clipboard,
    };

    #[test]
    fn quic_abi_roundtrip() {
        let port: u16 = 19333;
        let accept_thread = thread::spawn(move || unsafe {
            sglink_quic_accept(
                port,
                1,
                c"00112233445566778899aabbccddeeff".as_ptr(),
                c"quic-phone".as_ptr(),
            )
        });

        // Give the listener a moment to bind.
        thread::sleep(std::time::Duration::from_millis(300));
        let id = unsafe { sglink_quic_open(c"127.0.0.1".as_ptr(), port) };
        assert!(id > 0, "open failed: {id}");
        let rc = unsafe {
            sglink_quic_handshake(
                id,
                0,
                c"ffeeddccbbaa99887766554433221100".as_ptr(),
                c"quic-pc".as_ptr(),
            )
        };
        assert_eq!(rc, 0, "handshake failed");
        let server_id = accept_thread.join().expect("accept thread");
        assert!(server_id > 0, "accept failed: {server_id}");

        let send_rc = unsafe { sglink_quic_send_clipboard(id, c"hello over quic abi".as_ptr()) };
        assert_eq!(send_rc, 0);

        let mut kind = 9u32;
        let mut number = 0i32;
        let mut text = [0i8; 256];
        let mut rc = 1;
        for _ in 0..50 {
            rc = unsafe {
                sglink_quic_poll(
                    server_id,
                    &mut kind,
                    text.as_mut_ptr(),
                    text.len(),
                    &mut number,
                )
            };
            if rc == 0 {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(rc, 0, "no event received");
        assert_eq!(kind, 0);
        let received = unsafe { CStr::from_ptr(text.as_ptr()) }.to_str().unwrap();
        assert_eq!(received, "hello over quic abi");

        sglink_quic_close(id);
        sglink_quic_close(server_id);
    }
}

// ---------------------------------------------------------------------------
// Windows link ABI（SOCKET 句柄版，std::net::TcpStream；无需 tokio/quinn）
// 与 unix 版同名同语义，句柄为 u64（Win64 SOCKET）。
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win_link_abi {
    use std::ffi::c_char;
    use std::mem::ManuallyDrop;
    use std::net::TcpStream;
    use std::os::windows::io::{FromRawSocket, IntoRawSocket, RawSocket};

    use sglink_interconnect::channel::{
        ChannelError, ChatMessage, InputEvent, Link, LinkMessage, MediaPacket, read_message,
        send_chat, send_input, send_media, write_message,
    };
    use sglink_interconnect::{InterconnectEvent, InterconnectHello, LinkRole, NotificationEvent};

    use super::{CStr, ERR_INVALID_ARG, ERR_PROTOCOL, copy_cstr};

    fn stream_from_handle(handle: u64) -> Option<ManuallyDrop<TcpStream>> {
        if handle == 0 {
            return None;
        }
        // SAFETY: caller guarantees the socket stays open for the call duration.
        Some(ManuallyDrop::new(unsafe {
            TcpStream::from_raw_socket(handle as RawSocket)
        }))
    }

    fn hello_from_args(
        role: u32,
        device_id_hex: *const c_char,
        name: *const c_char,
    ) -> Option<InterconnectHello> {
        if device_id_hex.is_null() {
            return None;
        }
        let role = if role == 0 {
            LinkRole::Pc
        } else {
            LinkRole::Phone
        };
        let device_id = unsafe { CStr::from_ptr(device_id_hex) }
            .to_string_lossy()
            .into_owned();
        let name = if name.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_string_lossy()
                .into_owned()
        };
        Some(InterconnectHello::new(role, device_id, name))
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_handshake(
        handle: u64,
        role: u32,
        device_id_hex: *const c_char,
        name: *const c_char,
    ) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        let Some(hello) = hello_from_args(role, device_id_hex, name) else {
            return ERR_INVALID_ARG;
        };
        match Link::handshake(&mut *stream, &hello) {
            Ok(_) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_handshake_responder(
        handle: u64,
        role: u32,
        device_id_hex: *const c_char,
        name: *const c_char,
    ) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        let Some(hello) = hello_from_args(role, device_id_hex, name) else {
            return ERR_INVALID_ARG;
        };
        match Link::handshake_responder(&mut *stream, &hello) {
            Ok(_) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_chat(
        handle: u64,
        sender: *const c_char,
        body: *const c_char,
        sent_at_ms: u64,
    ) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        if body.is_null() {
            return ERR_INVALID_ARG;
        }
        let text = |ptr: *const c_char| -> String {
            if ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        let message = ChatMessage::new(text(sender), text(body), sent_at_ms);
        match send_chat(&mut *stream, &message) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// 发送一条反向控制输入事件（kind: 0=Tap 1=Swipe 2=Key 3=Text）。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_input(
        handle: u64,
        kind: u32,
        a: f32,
        b: f32,
        c: f32,
        d: f32,
        extra: u64,
    ) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        let event = match kind {
            0 => InputEvent::Tap { x: a, y: b },
            1 => InputEvent::Swipe {
                from_x: a,
                from_y: b,
                to_x: c,
                to_y: d,
                duration_ms: extra as u32,
            },
            2 => InputEvent::Key {
                code: a as u32,
                down: b > 0.0,
            },
            _ => return ERR_INVALID_ARG,
        };
        match send_input(&mut *stream, &event) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_media(
        handle: u64,
        codec: u32,
        flags: u32,
        width: u16,
        height: u16,
        pts_ms: u64,
        payload: *const u8,
        payload_len: usize,
    ) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        if payload.is_null() || payload_len == 0 {
            return ERR_INVALID_ARG;
        }
        let bytes = unsafe { std::slice::from_raw_parts(payload, payload_len) };
        let packet = MediaPacket {
            codec: codec as u8,
            flags: flags as u8,
            width,
            height,
            pts_ms,
            payload: bytes.to_vec(),
        };
        match send_media(&mut *stream, &packet) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_clipboard(handle: u64, text: *const c_char) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        if text.is_null() {
            return ERR_INVALID_ARG;
        }
        let value = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        match write_message(
            &mut *stream,
            &LinkMessage::Event(InterconnectEvent::ClipboardText(value)),
        ) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_notification(
        handle: u64,
        app: *const c_char,
        title: *const c_char,
        body: *const c_char,
        posted_at_ms: u64,
    ) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        if app.is_null() {
            return ERR_INVALID_ARG;
        }
        let text = |ptr: *const c_char| -> String {
            if ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        let event = InterconnectEvent::Notification(NotificationEvent {
            app: text(app),
            title: text(title),
            body: text(body),
            posted_at_ms,
        });
        match write_message(&mut *stream, &LinkMessage::Event(event)) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_battery(
        handle: u64,
        level_percent: u32,
        charging: u32,
    ) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        let event = InterconnectEvent::Battery {
            level_percent: level_percent.min(100) as u8,
            charging: charging != 0,
        };
        match write_message(&mut *stream, &LinkMessage::Event(event)) {
            Ok(()) => 0,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_poll(
        handle: u64,
        out_kind: *mut u32,
        out_text: *mut c_char,
        text_cap: usize,
        out_number: *mut i32,
    ) -> i32 {
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        if out_kind.is_null() || out_text.is_null() || text_cap == 0 {
            return ERR_INVALID_ARG;
        }
        match read_message(&mut *stream) {
            Ok(Some(LinkMessage::Event(event))) => {
                let (kind, text, number) = match event {
                    InterconnectEvent::ClipboardText(text) => (0u32, text, 0),
                    InterconnectEvent::Notification(n) => {
                        (1u32, format!("{}: {} - {}", n.app, n.title, n.body), 0)
                    }
                    InterconnectEvent::Battery {
                        level_percent,
                        charging,
                    } => (
                        2u32,
                        String::new(),
                        if charging {
                            level_percent as i32
                        } else {
                            -(level_percent as i32)
                        },
                    ),
                    other => (3u32, format!("{other:?}"), 0),
                };
                unsafe {
                    *out_kind = kind;
                    if !out_number.is_null() {
                        *out_number = number;
                    }
                }
                copy_cstr(&text, out_text, text_cap);
                0
            }
            Ok(Some(LinkMessage::Chat(message))) => {
                unsafe {
                    *out_kind = 4;
                    if !out_number.is_null() {
                        *out_number = 0;
                    }
                }
                copy_cstr(
                    &format!("{}|{}", message.sender, message.body),
                    out_text,
                    text_cap,
                );
                0
            }
            Ok(Some(LinkMessage::Media(_))) => 1,
            Ok(Some(_)) => 1,
            Ok(None) => 2,
            Err(ChannelError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => 1,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// Connect to host:port (returns SOCKET handle, 0 on failure).
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_open(host: *const c_char, port: u16) -> u64 {
        if host.is_null() {
            return 0;
        }
        let host = unsafe { CStr::from_ptr(host) }
            .to_string_lossy()
            .into_owned();
        match TcpStream::connect((host.as_str(), port)) {
            Ok(stream) => stream.into_raw_socket() as u64,
            Err(err) => {
                eprintln!("sglink_link_open failed: {err}");
                0
            }
        }
    }

    /// Close a SOCKET handle opened by `sglink_link_open` (or accepted by the shell).
    #[unsafe(no_mangle)]
    pub extern "C" fn sglink_link_close(handle: u64) -> i32 {
        if handle == 0 {
            return ERR_INVALID_ARG;
        }
        let stream = unsafe { TcpStream::from_raw_socket(handle as RawSocket) };
        drop(stream);
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_send_file(handle: u64, path: *const c_char) -> i32 {
        use sglink_interconnect::channel::send_file_raw;
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        if path.is_null() {
            return ERR_INVALID_ARG;
        }
        let path = unsafe { CStr::from_ptr(path) }
            .to_string_lossy()
            .into_owned();
        match send_file_raw(&mut *stream, std::path::Path::new(&path), 1) {
            Ok(_) => 0,
            Err(ChannelError::NotPermitted) => -3,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_link_recv_file(
        handle: u64,
        save_dir: *const c_char,
        out_path: *mut c_char,
        path_cap: usize,
        out_size: *mut u64,
    ) -> i32 {
        use sglink_interconnect::channel::receive_file;
        let Some(mut stream) = stream_from_handle(handle) else {
            return ERR_INVALID_ARG;
        };
        if save_dir.is_null() || out_path.is_null() || path_cap == 0 {
            return ERR_INVALID_ARG;
        }
        let dir = unsafe { CStr::from_ptr(save_dir) }
            .to_string_lossy()
            .into_owned();
        match receive_file(&mut *stream, std::path::Path::new(&dir)) {
            Ok((path, size)) => {
                copy_cstr(&path.to_string_lossy(), out_path, path_cap);
                if !out_size.is_null() {
                    unsafe { *out_size = size };
                }
                0
            }
            Err(ChannelError::Closed) => 1,
            Err(ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }
}

mod p2p_abi {
    //! P2P（打洞 + QUIC）会话的 C ABI：仅暴露事件轮询接口，供 Android 端使用。
    //!
    //! 与 TCP 链路（`sglink_link_*`）语义一致：`poll` 返回事件，`send_*` 发送消息，
    //! 区别在于底层是 STUN + UDP 打洞 + QUIC。

    use std::collections::HashMap;
    use std::ffi::{CStr, c_char};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{LazyLock, Mutex};

    use sglink_interconnect::channel::{
        ChatMessage, InputEvent, Link, LinkMessage, read_message, send_chat, send_input,
    };
    use sglink_interconnect::{InterconnectHello, LinkRole};
    use sglink_p2p::duplex::{BlockingRecv, BlockingSend};
    use sglink_p2p::punch::{PunchConfig, PunchOutcome, bind_socket, punch};
    use sglink_p2p::tunnel::P2pTunnel;

    use super::{ERR_INVALID_ARG, ERR_PROTOCOL, copy_cstr};

    /// 一个 P2P 会话：写半边 + 事件通道。
    struct P2pSession {
        writer: Option<BlockingSend>,
        events: Receiver<String>,
    }

    fn sessions() -> &'static Mutex<HashMap<u32, P2pSession>> {
        static SESSIONS: LazyLock<Mutex<HashMap<u32, P2pSession>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        &SESSIONS
    }

    fn next_id() -> u32 {
        static NEXT: AtomicU32 = AtomicU32::new(2000);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn cstr(value: *const c_char) -> String {
        if value.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(value) }
                .to_string_lossy()
                .into_owned()
        }
    }

    /// 把读/写两半组合成 Read+Write（握手需要同时读写）。
    struct Pair<'a> {
        reader: &'a mut BlockingRecv,
        writer: &'a mut BlockingSend,
    }

    impl std::io::Read for Pair<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.reader.read(buf)
        }
    }

    impl std::io::Write for Pair<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.writer.write(buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.writer.flush()
        }
    }

    /// 通过中继信箱 PUT 自己的候选。
    fn signal_put(server: &str, room: &str, mailbox: &str, candidate: &str) -> bool {
        use std::io::{BufRead, BufReader, Write};
        let Ok(mut stream) = std::net::TcpStream::connect(server) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
        if stream
            .write_all(format!("SGLINK-SIGNAL PUT {room} {mailbox} {candidate}\n").as_bytes())
            .is_err()
        {
            return false;
        }
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).is_ok()
    }

    /// 循环 TAKE 对端信箱，直到拿到候选（超时返回 None）。
    fn signal_take(
        server: &str,
        room: &str,
        mailbox: &str,
        timeout: std::time::Duration,
    ) -> Option<String> {
        use std::io::{BufRead, BufReader, Write};
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if let Ok(mut stream) = std::net::TcpStream::connect(server) {
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                if stream
                    .write_all(format!("SGLINK-SIGNAL TAKE {room} {mailbox}\n").as_bytes())
                    .is_ok()
                {
                    let mut reply = String::new();
                    let _ = BufReader::new(stream).read_line(&mut reply);
                    let reply = reply.trim();
                    if !reply.is_empty() && reply != "SGLINK-NONE" {
                        return Some(reply.to_string());
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        None
    }

    /// 把 0.0.0.0 绑定地址转成对端可达的候选（用局域网 IP）。
    fn reachable_candidate(local: std::net::SocketAddr) -> String {
        if !local.ip().is_unspecified() {
            return local.to_string();
        }
        let lan_ip = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|socket| {
                socket.connect("8.8.8.8:80")?;
                socket.local_addr()
            })
            .map(|addr| addr.ip().to_string())
            .unwrap_or_else(|_| "127.0.0.1".to_string());
        format!("{lan_ip}:{}", local.port())
    }

    fn token(room: &str, device_id: &str) -> [u8; 16] {
        let mut token = [0u8; 16];
        for (index, byte) in room.bytes().chain(device_id.bytes()).enumerate() {
            token[index % 16] = token[index % 16].wrapping_add(byte).rotate_left(1);
        }
        token
    }

    /// 启动 P2P 会话（`caller=false` 为被叫方监听，`true` 为主叫方）。
    ///
    /// 返回会话 id（>0）或负错误码；实际连接在后台线程进行，事件通过 `poll` 取。
    unsafe fn start(
        caller: bool,
        server: *const c_char,
        room: *const c_char,
        device_id: *const c_char,
        name: *const c_char,
    ) -> i32 {
        if server.is_null() || room.is_null() || device_id.is_null() {
            return ERR_INVALID_ARG;
        }
        let server = cstr(server);
        let room = cstr(room);
        let device = cstr(device_id);
        let device_name = if name.is_null() {
            "device".to_string()
        } else {
            cstr(name)
        };
        let (tx, rx) = channel::<String>();
        let id = next_id();
        let role = if caller {
            LinkRole::Pc
        } else {
            LinkRole::Phone
        };
        let (my_box, peer_box) = if caller { ("a", "b") } else { ("b", "a") };
        let token_value = token(&room, &device);

        // 先注册会话（写端等连接建立后由后台线程填入）
        if let Ok(mut guard) = sessions().lock() {
            guard.insert(
                id,
                P2pSession {
                    writer: None,
                    events: rx,
                },
            );
        }

        std::thread::spawn(move || {
            let socket = match bind_socket(false) {
                Ok(socket) => socket,
                Err(error) => {
                    let _ = tx.send(format!("p2p:error:UDP 绑定失败 {error}"));
                    return;
                }
            };
            let local = match socket.local_addr() {
                Ok(addr) => reachable_candidate(addr),
                Err(error) => {
                    let _ = tx.send(format!("p2p:error:读取本地地址失败 {error}"));
                    return;
                }
            };
            // 用 STUN 拿公网候选，失败则退回局域网候选
            let candidate = sglink_p2p::stun::default_servers()
                .iter()
                .filter_map(|server| {
                    use std::net::ToSocketAddrs;
                    let address = server.to_socket_addrs().ok()?.next()?;
                    sglink_p2p::stun::query(&address, std::time::Duration::from_secs(2)).ok()
                })
                .next()
                .map(|addr| addr.to_string())
                .unwrap_or(local);

            if !signal_put(&server, &room, my_box, &candidate) {
                let _ = tx.send("p2p:error:候选交换失败（服务器不可达）".to_string());
                return;
            }
            let Some(peer) =
                signal_take(&server, &room, peer_box, std::time::Duration::from_secs(10))
            else {
                let _ = tx.send("p2p:error:等待对端候选超时".to_string());
                return;
            };
            let Ok(peer_addr) = peer.parse::<std::net::SocketAddr>() else {
                let _ = tx.send("p2p:error:对端候选无效".to_string());
                return;
            };
            let punched_socket =
                match punch(socket, &[peer_addr], &token_value, PunchConfig::default()) {
                    PunchOutcome::Punched { socket, .. } => socket,
                    PunchOutcome::Timeout => {
                        let _ = tx.send("p2p:error:打洞超时".to_string());
                        return;
                    }
                };
            let tunnel = if caller {
                P2pTunnel::connect(punched_socket, peer_addr)
            } else {
                P2pTunnel::accept(punched_socket)
            };
            let Ok(tunnel) = tunnel else {
                let _ = tx.send("p2p:error:QUIC 建链失败".to_string());
                return;
            };
            let (mut reader, mut writer_half) = tunnel.into_parts();
            let hello = InterconnectHello::new(role, device.as_str(), device_name.as_str());
            let handshake_ok = {
                let mut pair = Pair {
                    reader: &mut reader,
                    writer: &mut writer_half,
                };
                if caller {
                    Link::handshake(&mut pair, &hello).is_ok()
                } else {
                    Link::handshake_responder(&mut pair, &hello).is_ok()
                }
            };
            if !handshake_ok {
                let _ = tx.send("p2p:error:握手失败".to_string());
                return;
            }
            let _ = tx.send("p2p:ready:直连（P2P）".to_string());
            // 把写半边登记进会话，供后续 send 使用
            if let Ok(mut guard) = sessions().lock()
                && let Some(session) = guard.get_mut(&id)
            {
                session.writer = Some(writer_half);
            }

            loop {
                match read_message(&mut reader) {
                    Ok(Some(LinkMessage::Chat(message))) => {
                        let _ = tx.send(format!("p2p:chat:{}|{}", message.sender, message.body));
                    }
                    Ok(Some(LinkMessage::Event(event))) => {
                        let _ = tx.send(format!("p2p:event:{event:?}"));
                    }
                    Ok(Some(LinkMessage::Input(event))) => {
                        let _ = tx.send(format!("p2p:input:{event:?}"));
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
            let _ = tx.send("p2p:closed:会话结束".to_string());
        });

        id as i32
    }

    /// 启动被叫方（监听）会话。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_p2p_listen(
        server: *const c_char,
        room: *const c_char,
        device_id: *const c_char,
        name: *const c_char,
    ) -> i32 {
        unsafe { start(false, server, room, device_id, name) }
    }

    /// 启动主叫方会话。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_p2p_call(
        server: *const c_char,
        room: *const c_char,
        device_id: *const c_char,
        name: *const c_char,
    ) -> i32 {
        unsafe { start(true, server, room, device_id, name) }
    }

    /// 轮询事件（语义同 `sglink_link_poll`）。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_p2p_poll(
        id: i32,
        out_kind: *mut u32,
        out_text: *mut c_char,
        text_cap: usize,
        out_number: *mut i32,
    ) -> i32 {
        if out_kind.is_null() || out_text.is_null() || text_cap == 0 || id <= 0 {
            return ERR_INVALID_ARG;
        }
        let Ok(guard) = sessions().lock() else {
            return ERR_INVALID_ARG;
        };
        let Some(session) = guard.get(&(id as u32)) else {
            return ERR_INVALID_ARG;
        };
        match session.events.try_recv() {
            Ok(text) => {
                let (kind, payload) = if let Some(rest) = text.strip_prefix("p2p:chat:") {
                    (4u32, rest.to_string())
                } else if let Some(rest) = text.strip_prefix("p2p:error:") {
                    (1u32, rest.to_string())
                } else if let Some(rest) = text.strip_prefix("p2p:ready:") {
                    (6u32, rest.to_string())
                } else if let Some(rest) = text.strip_prefix("p2p:closed:") {
                    (2u32, rest.to_string())
                } else {
                    (3u32, text)
                };
                unsafe {
                    *out_kind = kind;
                    if !out_number.is_null() {
                        *out_number = 0;
                    }
                }
                copy_cstr(&payload, out_text, text_cap);
                0
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => 1,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => 2,
        }
    }

    /// 发送聊天消息。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_p2p_send_chat(
        id: i32,
        sender: *const c_char,
        body: *const c_char,
        sent_at_ms: u64,
    ) -> i32 {
        if body.is_null() || id <= 0 {
            return ERR_INVALID_ARG;
        }
        let message = ChatMessage::new(cstr(sender), cstr(body), sent_at_ms);
        let Ok(mut guard) = sessions().lock() else {
            return ERR_INVALID_ARG;
        };
        let Some(session) = guard.get_mut(&(id as u32)) else {
            return ERR_INVALID_ARG;
        };
        let Some(writer) = session.writer.as_mut() else {
            return -6; // 尚未连上
        };
        match send_chat(writer, &message) {
            Ok(()) => 0,
            Err(sglink_interconnect::channel::ChannelError::Protocol(_)) => ERR_PROTOCOL,
            Err(_) => -5,
        }
    }

    /// 发送输入事件（kind: 0=Tap 1=Swipe 2=Key）。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_p2p_send_input(
        id: i32,
        kind: u32,
        a: f32,
        b: f32,
        c: f32,
        d: f32,
        extra: u64,
    ) -> i32 {
        if id <= 0 {
            return ERR_INVALID_ARG;
        }
        let event = match kind {
            0 => InputEvent::Tap { x: a, y: b },
            1 => InputEvent::Swipe {
                from_x: a,
                from_y: b,
                to_x: c,
                to_y: d,
                duration_ms: extra as u32,
            },
            2 => InputEvent::Key {
                code: a as u32,
                down: b > 0.0,
            },
            _ => return ERR_INVALID_ARG,
        };
        let Ok(mut guard) = sessions().lock() else {
            return ERR_INVALID_ARG;
        };
        let Some(session) = guard.get_mut(&(id as u32)) else {
            return ERR_INVALID_ARG;
        };
        let Some(writer) = session.writer.as_mut() else {
            return -6; // 尚未连上
        };
        match send_input(writer, &event) {
            Ok(()) => 0,
            Err(_) => -5,
        }
    }

    /// 关闭会话。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sglink_p2p_close(id: i32) -> i32 {
        if id <= 0 {
            return ERR_INVALID_ARG;
        }
        if let Ok(mut guard) = sessions().lock() {
            guard.remove(&(id as u32));
            return 0;
        }
        -5
    }
}
