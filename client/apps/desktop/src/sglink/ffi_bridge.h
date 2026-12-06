// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink: 动态加载 Rust 核心（libsglink_ffi），让 C++ 客户端与 Rust 业务核心解耦。
#ifndef SGLINK_DESKTOP_FFI_BRIDGE_H_
#define SGLINK_DESKTOP_FFI_BRIDGE_H_

#include <string>

namespace crossdesk::sglink {

/// Whether the Rust FFI library could be loaded.
bool FfiAvailable();

/// Version string reported by the Rust FFI layer, or "unavailable".
std::string FfiVersion();

/// Load the Rust-managed device identity from `seed_path`, creating and
/// persisting a new seed on first run. Returns the hex device id, or an empty
/// string when the FFI library is unavailable.
std::string EnsureIdentity(const std::string &seed_path);

/// Hex device id of the loaded identity (empty when unavailable).
std::string LocalDeviceId();

/// Sign `message` with the loaded identity; returns hex signature or empty.
std::string SignHex(const std::string &message);

}  // namespace crossdesk::sglink

#endif  // SGLINK_DESKTOP_FFI_BRIDGE_H_
