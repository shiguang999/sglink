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

}  // namespace crossdesk::sglink

#endif  // SGLINK_DESKTOP_FFI_BRIDGE_H_
