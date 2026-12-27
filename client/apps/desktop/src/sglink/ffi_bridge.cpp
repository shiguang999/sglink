// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink: dlopen/LoadLibrary binding to the Rust core (libsglink_ffi).
//
// The library is looked up next to the executable first, then in the system
// library path. A missing library degrades gracefully (FfiAvailable() false).
// Device identity lives in Rust; this bridge only persists the 32-byte seed
// in a private file (later: OS secure storage).

#include "sglink/ffi_bridge.h"

#include <array>
#include <cstdlib>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <string>
#include <vector>

#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace crossdesk::sglink {
namespace {

// Rust FFI 的链路句柄：POSIX=int fd，Windows=u64 SOCKET（见 crates/platform/sglink-ffi win_link_abi）
#ifdef _WIN32
using SgLinkFfiHandle = std::uint64_t;
#else
using SgLinkFfiHandle = int32_t;
#endif


using VersionFn = const char* (*)();
using DeviceCreateFn = void* (*)();
using DeviceFromSeedFn = void* (*)(const uint8_t*);
using DeviceDestroyFn = void (*)(void*);
using DeviceSeedFn = int32_t (*)(const void*, uint8_t*, size_t);
using DeviceIdHexFn = int32_t (*)(const void*, char*, size_t);
using DeviceSignFn = int32_t (*)(const void*, const uint8_t*, size_t, uint8_t*, size_t);
using DevicePublicKeyFn = int32_t (*)(const void*, uint8_t*, size_t);
using LinkSendFileFn = int32_t (*)(SgLinkFfiHandle, const char*);
using LinkRecvFileFn = int32_t (*)(SgLinkFfiHandle, const char*, char*, size_t, uint64_t*);
using LinkHandshakeFn = int32_t (*)(SgLinkFfiHandle, uint32_t, const char*, const char*);
using LinkHandshakeResponderFn = int32_t (*)(SgLinkFfiHandle, uint32_t, const char*, const char*);
using LinkSendClipboardFn = int32_t (*)(SgLinkFfiHandle, const char*);
using LinkSendNotificationFn = int32_t (*)(SgLinkFfiHandle, const char*, const char*, const char*, uint64_t);
using LinkSendBatteryFn = int32_t (*)(SgLinkFfiHandle, uint32_t, uint32_t);
using LinkPollFn = int32_t (*)(SgLinkFfiHandle, uint32_t*, char*, size_t, int32_t*);
using HelloEncodeFn = int32_t (*)(uint32_t, const char*, const char*, uint8_t*, size_t, size_t*);
using DiscoveryEncodeFn = int32_t (*)(uint32_t, const char*, const char*, uint16_t, uint8_t*, size_t, size_t*);
using DiscoveryDecodeFn = int32_t (*)(const uint8_t*, size_t, uint32_t*, char*, size_t, char*, size_t, uint16_t*);
using TicketIssueFn = int32_t (*)(const void*, const char*, uint32_t, uint32_t, const char*, uint8_t*, size_t, size_t*, char*, size_t);
using TicketVerifyFn = int32_t (*)(const uint8_t*, const uint8_t*, size_t, const char*, uint64_t, uint32_t*, uint64_t*, char*, size_t);
using TicketVerifyBearerFn = int32_t (*)(const uint8_t*, const uint8_t*, size_t, uint64_t, uint32_t*, uint64_t*, char*, size_t, char*, size_t);
using ClipboardEncodeFn = int32_t (*)(const char*, uint8_t*, size_t, size_t*);
using ClipboardDecodeFn = int32_t (*)(const uint8_t*, size_t, char*, size_t);
using FileOfferEncodeFn = int32_t (*)(const char*, uint64_t, const char*, uint8_t*, size_t, size_t*);
using FileOfferDecodeFn = int32_t (*)(const uint8_t*, size_t, char*, size_t, uint64_t*, char*, size_t);

std::once_flag g_load_once;
void* g_handle = nullptr;
VersionFn g_version_fn = nullptr;
DeviceCreateFn g_device_create = nullptr;
DeviceFromSeedFn g_device_from_seed = nullptr;
DeviceDestroyFn g_device_destroy = nullptr;
DeviceSeedFn g_device_seed = nullptr;
DeviceIdHexFn g_device_id_hex = nullptr;
DeviceSignFn g_device_sign = nullptr;
DevicePublicKeyFn g_device_public_key = nullptr;
LinkSendFileFn g_link_send_file = nullptr;
LinkRecvFileFn g_link_recv_file = nullptr;
LinkHandshakeFn g_link_handshake = nullptr;
LinkHandshakeResponderFn g_link_handshake_responder = nullptr;
LinkSendClipboardFn g_link_send_clipboard = nullptr;
LinkSendNotificationFn g_link_send_notification = nullptr;
LinkSendBatteryFn g_link_send_battery = nullptr;
LinkPollFn g_link_poll = nullptr;
HelloEncodeFn g_hello_encode = nullptr;
DiscoveryEncodeFn g_discovery_encode = nullptr;
DiscoveryDecodeFn g_discovery_decode = nullptr;
TicketIssueFn g_ticket_issue = nullptr;
TicketVerifyFn g_ticket_verify = nullptr;
TicketVerifyBearerFn g_ticket_verify_bearer = nullptr;
ClipboardEncodeFn g_clipboard_encode = nullptr;
ClipboardDecodeFn g_clipboard_decode = nullptr;
FileOfferEncodeFn g_file_offer_encode = nullptr;
FileOfferDecodeFn g_file_offer_decode = nullptr;

std::mutex g_identity_mutex;
void* g_device = nullptr;
std::string g_device_id;
bool g_has_seed = false;
std::array<uint8_t, 32> g_seed{};

std::filesystem::path ExecutableDir() {
#ifdef _WIN32
  wchar_t buf[MAX_PATH] = {0};
  const DWORD n = GetModuleFileNameW(nullptr, buf, MAX_PATH);
  if (n == 0 || n >= MAX_PATH) return {};
  return std::filesystem::path(buf).parent_path();
#else
  char buf[4096] = {0};
  const ssize_t n = readlink("/proc/self/exe", buf, sizeof(buf) - 1);
  if (n <= 0) return {};
  return std::filesystem::path(std::string(buf, static_cast<size_t>(n))).parent_path();
#endif
}

void* OpenLibrary(const char* name) {
#ifdef _WIN32
  return reinterpret_cast<void*>(LoadLibraryA(name));
#else
  return dlopen(name, RTLD_NOW | RTLD_LOCAL);
#endif
}

void* Symbol(void* handle, const char* name) {
#ifdef _WIN32
  return reinterpret_cast<void*>(GetProcAddress(reinterpret_cast<HMODULE>(handle), name));
#else
  return dlsym(handle, name);
#endif
}

void Load() {
  const auto dir = ExecutableDir();
  std::vector<std::filesystem::path> candidates;
#ifdef _WIN32
  constexpr const char* kLibraryName = "sglink_ffi.dll";
#elif defined(__APPLE__)
  constexpr const char* kLibraryName = "libsglink_ffi.dylib";
#else
  constexpr const char* kLibraryName = "libsglink_ffi.so";
#endif
  if (!dir.empty()) {
    candidates.push_back(dir / kLibraryName);
    candidates.push_back(dir / ".." / "lib" / kLibraryName);
    candidates.push_back(dir / ".." / "Frameworks" / kLibraryName);
  }
  candidates.emplace_back(kLibraryName);

  for (const auto& candidate : candidates) {
    g_handle = OpenLibrary(candidate.string().c_str());
    if (g_handle != nullptr) break;
  }
  if (g_handle == nullptr) return;

  g_version_fn = reinterpret_cast<VersionFn>(Symbol(g_handle, "sglink_ffi_version"));
  g_device_create = reinterpret_cast<DeviceCreateFn>(Symbol(g_handle, "sglink_device_create"));
  g_device_from_seed = reinterpret_cast<DeviceFromSeedFn>(Symbol(g_handle, "sglink_device_from_seed"));
  g_device_destroy = reinterpret_cast<DeviceDestroyFn>(Symbol(g_handle, "sglink_device_destroy"));
  g_device_seed = reinterpret_cast<DeviceSeedFn>(Symbol(g_handle, "sglink_device_seed"));
  g_device_id_hex = reinterpret_cast<DeviceIdHexFn>(Symbol(g_handle, "sglink_device_id_hex"));
  g_device_sign = reinterpret_cast<DeviceSignFn>(Symbol(g_handle, "sglink_device_sign"));
  g_device_public_key = reinterpret_cast<DevicePublicKeyFn>(Symbol(g_handle, "sglink_device_public_key"));
  g_link_send_file = reinterpret_cast<LinkSendFileFn>(Symbol(g_handle, "sglink_link_send_file"));
  g_link_recv_file = reinterpret_cast<LinkRecvFileFn>(Symbol(g_handle, "sglink_link_recv_file"));
  g_link_handshake = reinterpret_cast<LinkHandshakeFn>(Symbol(g_handle, "sglink_link_handshake"));
  g_link_handshake_responder = reinterpret_cast<LinkHandshakeResponderFn>(Symbol(g_handle, "sglink_link_handshake_responder"));
  g_link_send_clipboard = reinterpret_cast<LinkSendClipboardFn>(Symbol(g_handle, "sglink_link_send_clipboard"));
  g_link_send_notification = reinterpret_cast<LinkSendNotificationFn>(Symbol(g_handle, "sglink_link_send_notification"));
  g_link_send_battery = reinterpret_cast<LinkSendBatteryFn>(Symbol(g_handle, "sglink_link_send_battery"));
  g_link_poll = reinterpret_cast<LinkPollFn>(Symbol(g_handle, "sglink_link_poll"));
  g_hello_encode = reinterpret_cast<HelloEncodeFn>(Symbol(g_handle, "sglink_interconnect_encode_hello"));
  g_discovery_encode = reinterpret_cast<DiscoveryEncodeFn>(Symbol(g_handle, "sglink_interconnect_encode_discovery"));
  g_discovery_decode = reinterpret_cast<DiscoveryDecodeFn>(Symbol(g_handle, "sglink_interconnect_decode_discovery"));
  g_ticket_issue = reinterpret_cast<TicketIssueFn>(Symbol(g_handle, "sglink_ticket_issue"));
  g_ticket_verify = reinterpret_cast<TicketVerifyFn>(Symbol(g_handle, "sglink_ticket_verify"));
  g_ticket_verify_bearer = reinterpret_cast<TicketVerifyBearerFn>(Symbol(g_handle, "sglink_ticket_verify_bearer"));
  g_clipboard_encode = reinterpret_cast<ClipboardEncodeFn>(Symbol(g_handle, "sglink_interconnect_encode_clipboard"));
  g_clipboard_decode = reinterpret_cast<ClipboardDecodeFn>(Symbol(g_handle, "sglink_interconnect_decode_clipboard"));
  g_file_offer_encode = reinterpret_cast<FileOfferEncodeFn>(Symbol(g_handle, "sglink_interconnect_encode_file_offer"));
  g_file_offer_decode = reinterpret_cast<FileOfferDecodeFn>(Symbol(g_handle, "sglink_interconnect_decode_file_offer"));

  if (g_version_fn == nullptr || g_device_id_hex == nullptr) {
#ifdef _WIN32
    FreeLibrary(reinterpret_cast<HMODULE>(g_handle));
#else
    dlclose(g_handle);
#endif
    g_handle = nullptr;
    g_version_fn = nullptr;
    g_device_id_hex = nullptr;
  }
}

std::string HexEncode(const uint8_t* data, size_t len) {
  static constexpr char kHex[] = "0123456789abcdef";
  std::string out;
  out.reserve(len * 2);
  for (size_t i = 0; i < len; ++i) {
    out.push_back(kHex[data[i] >> 4]);
    out.push_back(kHex[data[i] & 0x0F]);
  }
  return out;
}

bool WriteSeed(const std::filesystem::path& path, const std::array<uint8_t, 32>& seed) {
  std::error_code ec;
  std::filesystem::create_directories(path.parent_path(), ec);
  std::ofstream file(path, std::ios::binary | std::ios::trunc);
  if (!file) return false;
  file.write(reinterpret_cast<const char*>(seed.data()), static_cast<std::streamsize>(seed.size()));
  file.close();
#ifndef _WIN32
  ::chmod(path.c_str(), S_IRUSR | S_IWUSR);
#endif
  return true;
}

bool ReadSeed(const std::filesystem::path& path, std::array<uint8_t, 32>& seed) {
  std::ifstream file(path, std::ios::binary);
  if (!file) return false;
  file.read(reinterpret_cast<char*>(seed.data()), static_cast<std::streamsize>(seed.size()));
  return file.gcount() == static_cast<std::streamsize>(seed.size());
}

}  // namespace

bool FfiAvailable() {
  std::call_once(g_load_once, Load);
  return g_version_fn != nullptr;
}

std::string FfiVersion() {
  std::call_once(g_load_once, Load);
  if (g_version_fn == nullptr) return "unavailable";
  const char* version = g_version_fn();
  return version != nullptr ? std::string(version) : std::string("unknown");
}

std::string EnsureIdentity(const std::string& seed_path) {
  std::call_once(g_load_once, Load);
  if (g_device_id_hex == nullptr) return {};
  std::lock_guard<std::mutex> lock(g_identity_mutex);
  if (g_device != nullptr) return g_device_id;

  std::array<uint8_t, 32> seed{};
  bool created = false;
  if (ReadSeed(seed_path, seed) && g_device_from_seed != nullptr) {
    g_device = g_device_from_seed(seed.data());
  } else if (g_device_create != nullptr && g_device_seed != nullptr) {
    g_device = g_device_create();
    if (g_device != nullptr && g_device_seed(g_device, seed.data(), seed.size()) != 0) {
      g_device_destroy != nullptr ? g_device_destroy(g_device) : void();
      g_device = nullptr;
    } else if (g_device != nullptr) {
      created = WriteSeed(seed_path, seed);
    }
  }
  if (g_device == nullptr) return {};
  g_seed = seed;
  g_has_seed = true;

  char id[33] = {0};
  if (g_device_id_hex(g_device, id, sizeof(id)) != 0) return {};
  g_device_id.assign(id);
  (void)created;
  return g_device_id;
}

std::string EnsureDefaultIdentity() {
  const char* home = std::getenv("HOME");
  const std::string base = std::string(home != nullptr ? home : ".");
  return EnsureIdentity(base + "/.cache/SgLink/sglink_identity.seed");
}

std::string LocalDeviceId() {
  std::lock_guard<std::mutex> lock(g_identity_mutex);
  return g_device_id;
}

bool LocalSeed(std::array<uint8_t, 32>& out) {
  std::call_once(g_load_once, Load);
  std::lock_guard<std::mutex> lock(g_identity_mutex);
  if (!g_has_seed) return false;
  out = g_seed;
  return true;
}

std::string LocalPublicKeyHex() {
  std::lock_guard<std::mutex> lock(g_identity_mutex);
  if (g_device == nullptr || g_device_public_key == nullptr) return {};
  std::array<uint8_t, 32> key{};
  if (g_device_public_key(g_device, key.data(), key.size()) != 0) return {};
  return HexEncode(key.data(), key.size());
}

std::string DecodeBase64(const std::string& text) {
  static constexpr char kAlphabet[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  std::array<int, 256> inverse{};
  inverse.fill(-1);
  for (int i = 0; i < 64; ++i) inverse[static_cast<unsigned char>(kAlphabet[i])] = i;
  std::string out;
  out.reserve(text.size() * 3 / 4 + 3);
  int buffer = 0;
  int bits = 0;
  for (unsigned char c : text) {
    if (c == '=') break;
    if (c == '\n' || c == '\r' || c == ' ' || c == '\t') continue;
    const int value = inverse[c];
    if (value < 0) return {};
    buffer = (buffer << 6) | value;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out.push_back(static_cast<char>((buffer >> bits) & 0xFF));
    }
  }
  return out;
}

bool VerifyTicketBearer(const std::string& ticket_cbor, uint64_t now_unix,
                        uint32_t* out_scope_bits, uint64_t* out_expires_at,
                        std::string* out_ticket_id_hex, std::string* out_peer_id_hex) {
  std::lock_guard<std::mutex> lock(g_identity_mutex);
  if (g_device == nullptr || g_ticket_verify_bearer == nullptr || g_device_public_key == nullptr) return false;
  std::array<uint8_t, 32> public_key{};
  if (g_device_public_key(g_device, public_key.data(), public_key.size()) != 0) return false;
  char ticket_id[33] = {0};
  char peer_id[33] = {0};
  uint32_t scope = 0;
  uint64_t expires = 0;
  const int rc = g_ticket_verify_bearer(
      public_key.data(), reinterpret_cast<const uint8_t*>(ticket_cbor.data()), ticket_cbor.size(),
      now_unix, &scope, &expires, ticket_id, sizeof(ticket_id), peer_id, sizeof(peer_id));
  if (rc != 0) return false;
  if (out_scope_bits != nullptr) *out_scope_bits = scope;
  if (out_expires_at != nullptr) *out_expires_at = expires;
  if (out_ticket_id_hex != nullptr) out_ticket_id_hex->assign(ticket_id);
  if (out_peer_id_hex != nullptr) out_peer_id_hex->assign(peer_id);
  return true;
}

int LinkSendFile(SgLinkSocketHandle fd, const std::string& path) {
  if (g_link_send_file == nullptr) return -1;
  return g_link_send_file(static_cast<SgLinkFfiHandle>(fd), path.c_str());
}

int LinkRecvFile(SgLinkSocketHandle fd, const std::string& save_dir, std::string* out_path, uint64_t* out_size) {
  if (g_link_recv_file == nullptr || out_path == nullptr) return -1;
  char buffer[1024] = {0};
  const int rc = g_link_recv_file(static_cast<SgLinkFfiHandle>(fd), save_dir.c_str(), buffer, sizeof(buffer), out_size);
  if (rc == 0) out_path->assign(buffer);
  return rc;
}

int LinkHandshakeResponder(SgLinkSocketHandle fd, const std::string& device_id_hex, const std::string& name) {
  if (g_link_handshake_responder == nullptr) return -1;
  return g_link_handshake_responder(static_cast<SgLinkFfiHandle>(fd), 0 /* PC */, device_id_hex.c_str(), name.c_str());
}

int LinkHandshake(SgLinkSocketHandle fd, const std::string& device_id_hex, const std::string& name) {
  if (g_link_handshake == nullptr) return -1;
  return g_link_handshake(static_cast<SgLinkFfiHandle>(fd), 0 /* PC */, device_id_hex.c_str(), name.c_str());
}

int LinkSendClipboard(SgLinkSocketHandle fd, const std::string& text) {
  if (g_link_send_clipboard == nullptr) return -1;
  return g_link_send_clipboard(static_cast<SgLinkFfiHandle>(fd), text.c_str());
}

int LinkSendNotification(SgLinkSocketHandle fd, const std::string& app, const std::string& title,
                         const std::string& body, uint64_t posted_at_ms) {
  if (g_link_send_notification == nullptr) return -1;
  return g_link_send_notification(static_cast<SgLinkFfiHandle>(fd), app.c_str(), title.c_str(), body.c_str(), posted_at_ms);
}

int LinkSendBattery(SgLinkSocketHandle fd, uint32_t level_percent, bool charging) {
  if (g_link_send_battery == nullptr) return -1;
  return g_link_send_battery(static_cast<SgLinkFfiHandle>(fd), level_percent, charging ? 1u : 0u);
}

int LinkPoll(SgLinkSocketHandle fd, uint32_t* out_kind, std::string* out_text, int32_t* out_number) {
  if (g_link_poll == nullptr || out_kind == nullptr || out_text == nullptr) return -1;
  char buffer[512] = {0};
  return g_link_poll(static_cast<SgLinkFfiHandle>(fd), out_kind, buffer, sizeof(buffer), out_number)
      == 0
      ? (out_text->assign(buffer), 0)
      : 1;
}

std::string InterconnectHelloEncode(uint32_t role, const std::string& device_id_hex,
                                    const std::string& name) {
  std::call_once(g_load_once, Load);
  if (g_hello_encode == nullptr) return {};
  std::vector<uint8_t> buffer(4096);
  size_t out_len = 0;
  if (g_hello_encode(role, device_id_hex.c_str(), name.c_str(), buffer.data(), buffer.size(),
                     &out_len) != 0) {
    return {};
  }
  return std::string(reinterpret_cast<const char*>(buffer.data()), out_len);
}

std::string DiscoveryEncode(uint32_t role, const std::string& device_id_hex,
                            const std::string& name, uint16_t port) {
  std::call_once(g_load_once, Load);
  if (g_discovery_encode == nullptr) return {};
  std::vector<uint8_t> buffer(2048);
  size_t out_len = 0;
  if (g_discovery_encode(role, device_id_hex.c_str(), name.c_str(), port, buffer.data(),
                         buffer.size(), &out_len) != 0) {
    return {};
  }
  return std::string(reinterpret_cast<const char*>(buffer.data()), out_len);
}

bool DiscoveryDecode(const std::string& cbor, uint32_t* out_role, std::string* out_device_id_hex,
                     std::string* out_name, uint16_t* out_port) {
  if (g_discovery_decode == nullptr || out_role == nullptr || out_port == nullptr) return false;
  uint32_t role = 0;
  uint16_t port = 0;
  char device_id[64] = {0};
  char name[128] = {0};
  if (g_discovery_decode(reinterpret_cast<const uint8_t*>(cbor.data()), cbor.size(), &role,
                         device_id, sizeof(device_id), name, sizeof(name), &port) != 0) {
    return false;
  }
  *out_role = role;
  *out_port = port;
  if (out_device_id_hex != nullptr) out_device_id_hex->assign(device_id);
  if (out_name != nullptr) out_name->assign(name);
  return true;
}

std::string ClipboardEncode(const std::string& text) {
  if (g_clipboard_encode == nullptr) return {};
  std::vector<uint8_t> buffer(1 << 20);
  size_t out_len = 0;
  if (g_clipboard_encode(text.c_str(), buffer.data(), buffer.size(), &out_len) != 0) return {};
  buffer.resize(out_len);
  return std::string(reinterpret_cast<const char*>(buffer.data()), buffer.size());
}

std::string ClipboardDecode(const std::string& bytes) {
  if (g_clipboard_decode == nullptr) return {};
  std::vector<char> text(1 << 20);
  if (g_clipboard_decode(reinterpret_cast<const uint8_t*>(bytes.data()), bytes.size(), text.data(), text.size()) != 0) {
    return {};
  }
  return std::string(text.data());
}

std::string InterconnectSelfTest() {
  std::call_once(g_load_once, Load);
  if (g_clipboard_encode == nullptr || g_clipboard_decode == nullptr) return "unavailable";
  const std::string probe = "sg-selftest-\u4e2d\u6587";
  const auto encoded = ClipboardEncode(probe);
  if (encoded.empty()) return "failed";
  if (ClipboardDecode(encoded) != probe) return "failed";

  // 文件卡片事件往返（名称/大小/哈希）
  if (g_file_offer_encode == nullptr || g_file_offer_decode == nullptr) return "partial";
  std::vector<uint8_t> file_bytes(4096);
  size_t file_len = 0;
  if (g_file_offer_encode("selftest.bin", 2048, "0011223344556677", file_bytes.data(), file_bytes.size(), &file_len) != 0) {
    return "failed";
  }
  char name[128] = {0};
  char hash[128] = {0};
  uint64_t size = 0;
  if (g_file_offer_decode(file_bytes.data(), file_len, name, sizeof(name), &size, hash, sizeof(hash)) != 0) {
    return "failed";
  }
  if (std::string(name) != "selftest.bin" || size != 2048) return "failed";
  return "ok";
}

std::string IssueTicket(const std::string& peer_id_hex, uint32_t scope_bits,
                        uint32_t ttl_seconds, const std::string& label,
                        std::string* out_ticket_id_hex) {
  std::lock_guard<std::mutex> lock(g_identity_mutex);
  if (g_device == nullptr || g_ticket_issue == nullptr) return {};
  std::vector<uint8_t> buffer(4096);
  size_t out_len = 0;
  char ticket_id[33] = {0};
  const int rc = g_ticket_issue(g_device, peer_id_hex.c_str(), scope_bits, ttl_seconds,
                                label.c_str(), buffer.data(), buffer.size(), &out_len,
                                ticket_id, sizeof(ticket_id));
  if (rc != 0) return {};
  if (out_ticket_id_hex != nullptr) out_ticket_id_hex->assign(ticket_id);
  return std::string(reinterpret_cast<const char*>(buffer.data()), out_len);
}

bool VerifyTicket(const std::string& ticket_cbor, const std::string& peer_id_hex,
                  uint64_t now_unix, uint32_t* out_scope_bits,
                  uint64_t* out_expires_at, std::string* out_ticket_id_hex) {
  std::lock_guard<std::mutex> lock(g_identity_mutex);
  if (g_device == nullptr || g_ticket_verify == nullptr || g_device_public_key == nullptr) return false;
  std::array<uint8_t, 32> public_key{};
  if (g_device_public_key(g_device, public_key.data(), public_key.size()) != 0) return false;
  char ticket_id[33] = {0};
  uint32_t scope = 0;
  uint64_t expires = 0;
  const int rc = g_ticket_verify(
      public_key.data(), reinterpret_cast<const uint8_t*>(ticket_cbor.data()), ticket_cbor.size(),
      peer_id_hex.c_str(), now_unix, &scope, &expires, ticket_id, sizeof(ticket_id));
  if (rc != 0) return false;
  if (out_scope_bits != nullptr) *out_scope_bits = scope;
  if (out_expires_at != nullptr) *out_expires_at = expires;
  if (out_ticket_id_hex != nullptr) out_ticket_id_hex->assign(ticket_id);
  return true;
}

std::string SignHex(const std::string& message) {
  std::lock_guard<std::mutex> lock(g_identity_mutex);
  if (g_device == nullptr || g_device_sign == nullptr) return {};
  std::array<uint8_t, 64> signature{};
  const auto* data = reinterpret_cast<const uint8_t*>(message.data());
  if (g_device_sign(g_device, data, message.size(), signature.data(), signature.size()) != 0) return {};
  return HexEncode(signature.data(), signature.size());
}

}  // namespace crossdesk::sglink
