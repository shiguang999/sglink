// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(unsafe_code)] // This crate is the FFI boundary; unsafe is contained here.
//! SgLink C ABI.
//!
//! Native shells (Flutter desktop/Android, Java/Kotlin, ArkTS) call these
//! functions instead of linking Rust types. The ABI is intentionally small and
//! grows per milestone; higher-level bindings (UniFFI for Kotlin/Swift, NAPI
//! for ArkTS) are generated/published from this layer later.

use std::ffi::{CStr, c_char};

use sglink_identity::DeviceKey;

/// Version string of the FFI layer.
const FFI_VERSION: &CStr = c"0.1.0";

/// Device handle owned by the caller (opaque pointer).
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
///
/// Returns 0 on success, -1 on invalid arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_device_public_key(
    device: *const SglinkDevice,
    out: *mut u8,
    out_len: usize,
) -> i32 {
    if device.is_null() || out.is_null() || out_len < 32 {
        return -1;
    }
    // SAFETY: `device` is a valid handle per the FFI contract; `out` has at least 32 bytes.
    let device = unsafe { &*device };
    let key = device.key.public_key_bytes();
    unsafe { std::ptr::copy_nonoverlapping(key.as_ptr(), out, 32) };
    0
}

/// Write the short device id as a NUL-terminated hex string into `out`.
///
/// Returns 0 on success, -1 if the buffer is too small (`out_len` must be at
/// least 33) or arguments are invalid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sglink_device_id_hex(
    device: *const SglinkDevice,
    out: *mut c_char,
    out_len: usize,
) -> i32 {
    if device.is_null() || out.is_null() || out_len < 33 {
        return -1;
    }
    // SAFETY: `device` is a valid handle; `out` has at least 33 bytes.
    let device = unsafe { &*device };
    let mut hex = device.key.device_id().to_hex().into_bytes();
    hex.push(0);
    if hex.len() > out_len {
        return -1;
    }
    for (i, byte) in hex.iter().enumerate() {
        // SAFETY: bounds checked above.
        unsafe { *out.add(i) = *byte as c_char };
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_not_empty() {
        let v = unsafe { CStr::from_ptr(sglink_ffi_version()) };
        assert!(!v.to_bytes().is_empty());
    }

    #[test]
    fn device_handle_roundtrip() {
        let device = sglink_device_create();
        assert!(!device.is_null());
        let mut key = [0u8; 32];
        let rc = unsafe { sglink_device_public_key(device, key.as_mut_ptr(), key.len()) };
        assert_eq!(rc, 0);
        assert!(key.iter().any(|b| *b != 0));

        let mut id = [0i8; 33];
        let rc = unsafe { sglink_device_id_hex(device, id.as_mut_ptr(), id.len()) };
        assert_eq!(rc, 0);
        let text = unsafe { CStr::from_ptr(id.as_ptr()) };
        assert_eq!(text.to_str().unwrap().len(), 32);

        sglink_device_destroy(device);
    }
}
