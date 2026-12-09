// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink: 动态加载 Rust 核心（libsglink_ffi），让 C++ 客户端与 Rust 业务核心解耦。
#ifndef SGLINK_DESKTOP_FFI_BRIDGE_H_
#define SGLINK_DESKTOP_FFI_BRIDGE_H_

#include <array>
#include <cstdint>
#include <string>

namespace crossdesk::sglink {

/// 互联链路的 socket 句柄：POSIX 是 SgLinkSocketHandle fd，Windows 是 64 位 SOCKET。
#ifdef _WIN32
using SgLinkSocketHandle = std::uint64_t;
#else
using SgLinkSocketHandle = int;
#endif

/// Whether the Rust FFI library could be loaded.
bool FfiAvailable();

/// Version string reported by the Rust FFI layer, or "unavailable".
std::string FfiVersion();

/// Load the Rust-managed device identity from `seed_path`, creating and
/// persisting a new seed on first run. Returns the hex device id, or an empty
/// string when the FFI library is unavailable.
std::string EnsureIdentity(const std::string &seed_path);

/// Same as EnsureIdentity() using the default per-user seed path.
std::string EnsureDefaultIdentity();

/// Hex device id of the loaded identity (empty when unavailable).
std::string LocalDeviceId();

/// Copy the persisted 32-byte identity seed (false when unavailable).
bool LocalSeed(std::array<uint8_t, 32> &out);

/// Hex Ed25519 public key of the loaded identity (empty when unavailable).
std::string LocalPublicKeyHex();

/// Sign `message` with the loaded identity; returns hex signature or empty.
std::string SignHex(const std::string &message);

/// Bearer-mode ticket verification (audience = ticket's own peer field).
bool VerifyTicketBearer(const std::string &ticket_cbor, uint64_t now_unix,
                        uint32_t *out_scope_bits, uint64_t *out_expires_at,
                        std::string *out_ticket_id_hex, std::string *out_peer_id_hex);

/// Decode standard base64 (empty on error).
std::string DecodeBase64(const std::string &text);

/// Responder-side handshake on an accepted connection (phone dials PC).
int LinkHandshakeResponder(SgLinkSocketHandle fd, const std::string &device_id_hex, const std::string &name);

/// Send a local file over an established link fd.
int LinkSendFile(SgLinkSocketHandle fd, const std::string &path);

/// Receive one file from a link fd into `save_dir`; returns 0 on success.
int LinkRecvFile(SgLinkSocketHandle fd, const std::string &save_dir, std::string *out_path, uint64_t *out_size);

/// Perform the PC-side interconnect handshake on a connected socket fd.
int LinkHandshake(SgLinkSocketHandle fd, const std::string &device_id_hex, const std::string &name);

/// Send a clipboard-text event over a link fd.
int LinkSendClipboard(SgLinkSocketHandle fd, const std::string &text);

/// Send a notification event over a link fd.
int LinkSendNotification(SgLinkSocketHandle fd, const std::string &app, const std::string &title,
                         const std::string &body, uint64_t posted_at_ms);

/// Send a battery event over a link fd.
int LinkSendBattery(SgLinkSocketHandle fd, uint32_t level_percent, bool charging);

/// Poll one event from a non-blocking link fd (kind: 0 clipboard, 1 notification, 2 battery, 3 other).
int LinkPoll(SgLinkSocketHandle fd, uint32_t *out_kind, std::string *out_text, int32_t *out_number);

/// Encode an interconnect hello (role 0=PC 1=phone) as CBOR bytes.
std::string InterconnectHelloEncode(uint32_t role, const std::string &device_id_hex,
                                    const std::string &name);

/// Encode a LAN discovery announcement as CBOR bytes.
std::string DiscoveryEncode(uint32_t role, const std::string &device_id_hex,
                            const std::string &name, uint16_t port);

/// Decode a discovery announcement; returns false when it is not compatible.
bool DiscoveryDecode(const std::string &cbor, uint32_t *out_role, std::string *out_device_id_hex,
                     std::string *out_name, uint16_t *out_port);

/// Encode clipboard text as an interconnect event (CBOR bytes).
std::string ClipboardEncode(const std::string &text);

/// Decode an interconnect clipboard event back to UTF-8 text (empty on error).
std::string ClipboardDecode(const std::string &bytes);

/// Encode/decode self-test; returns "ok", "failed" or "unavailable".
std::string InterconnectSelfTest();

/// Issue a host-signed invite ticket (CBOR bytes). Returns empty on failure.
std::string IssueTicket(const std::string &peer_id_hex, uint32_t scope_bits,
                        uint32_t ttl_seconds, const std::string &label,
                        std::string *out_ticket_id_hex);

/// Verify a CBOR ticket for `peer_id_hex`; true on success.
bool VerifyTicket(const std::string &ticket_cbor, const std::string &peer_id_hex,
                  uint64_t now_unix, uint32_t *out_scope_bits,
                  uint64_t *out_expires_at, std::string *out_ticket_id_hex);

}  // namespace crossdesk::sglink

#endif  // SGLINK_DESKTOP_FFI_BRIDGE_H_
