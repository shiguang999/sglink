// SPDX-License-Identifier: AGPL-3.0-or-later
// Android JNI bridge over the SgLink C ABI (M1 skeleton).
#include <jni.h>

#include <chrono>

#include <cstdio>
#include <cstring>
#include <string>
#include <unordered_map>

#include "sglink.h"

namespace {
std::unordered_map<std::string, SglinkDevice*>& Devices() {
  static std::unordered_map<std::string, SglinkDevice*> devices;
  return devices;
}

std::string JStringToStd(JNIEnv* env, jstring value) {
  if (value == nullptr) return {};
  const char* chars = env->GetStringUTFChars(value, nullptr);
  std::string out = chars != nullptr ? chars : "";
  if (chars != nullptr) env->ReleaseStringUTFChars(value, chars);
  return out;
}
}  // namespace

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_ffi_SgLinkFfi_version(JNIEnv* env, jobject /*self*/) {
  return env->NewStringUTF(sglink_ffi_version());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_ffi_SgLinkFfi_createDevice(JNIEnv* env, jobject /*self*/) {
  SglinkDevice* device = sglink_device_create();
  if (device == nullptr) return nullptr;
  char id[33] = {0};
  if (sglink_device_id_hex(device, id, sizeof(id)) != 0) {
    sglink_device_destroy(device);
    return nullptr;
  }
  Devices()[id] = device;
  return env->NewStringUTF(id);
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_ffi_SgLinkFfi_deviceFromSeed(JNIEnv* env, jobject /*self*/, jbyteArray seed) {
  if (seed == nullptr || env->GetArrayLength(seed) != 32) return nullptr;
  jbyte bytes[32];
  env->GetByteArrayRegion(seed, 0, 32, bytes);
  SglinkDevice* device = sglink_device_from_seed(reinterpret_cast<const uint8_t*>(bytes));
  if (device == nullptr) return nullptr;
  char id[33] = {0};
  if (sglink_device_id_hex(device, id, sizeof(id)) != 0) {
    sglink_device_destroy(device);
    return nullptr;
  }
  Devices()[id] = device;
  return env->NewStringUTF(id);
}

extern "C" JNIEXPORT jbyteArray JNICALL
Java_com_sglink_ffi_SgLinkFfi_deviceSeed(JNIEnv* env, jobject /*self*/, jstring device_id) {
  auto it = Devices().find(JStringToStd(env, device_id));
  if (it == Devices().end()) return nullptr;
  jbyte seed[32];
  if (sglink_device_seed(it->second, reinterpret_cast<uint8_t*>(seed), sizeof(seed)) != 0) return nullptr;
  jbyteArray out = env->NewByteArray(32);
  env->SetByteArrayRegion(out, 0, 32, seed);
  return out;
}

extern "C" JNIEXPORT jbyteArray JNICALL
Java_com_sglink_ffi_SgLinkFfi_sign(JNIEnv* env, jobject /*self*/, jstring device_id,
                                   jbyteArray message) {
  auto it = Devices().find(JStringToStd(env, device_id));
  if (it == Devices().end() || message == nullptr) return nullptr;
  const jsize len = env->GetArrayLength(message);
  std::string buffer(static_cast<size_t>(len), '\0');
  env->GetByteArrayRegion(message, 0, len, reinterpret_cast<jbyte*>(buffer.data()));
  uint8_t signature[64];
  if (sglink_device_sign(it->second, reinterpret_cast<const uint8_t*>(buffer.data()),
                         buffer.size(), signature, sizeof(signature)) != 0) {
    return nullptr;
  }
  jbyteArray out = env->NewByteArray(64);
  env->SetByteArrayRegion(out, 0, 64, reinterpret_cast<const jbyte*>(signature));
  return out;
}

// --- Interconnect link (Rust fd ABI) -------------------------------------

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkOpen(JNIEnv* env, jobject /*self*/, jstring host, jint port) {
  const std::string host_text = JStringToStd(env, host);
  return sglink_link_open(host_text.c_str(), static_cast<uint16_t>(port));
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkHandshake(JNIEnv* env, jobject /*self*/, jint fd,
                                                jint role, jstring device_id, jstring name) {
  const std::string id = JStringToStd(env, device_id);
  const std::string dev_name = JStringToStd(env, name);
  return sglink_link_handshake(fd, static_cast<uint32_t>(role), id.c_str(), dev_name.c_str());
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkSendClipboard(JNIEnv* env, jobject /*self*/, jint fd,
                                                     jstring text) {
  const std::string value = JStringToStd(env, text);
  return sglink_link_send_clipboard(fd, value.c_str());
}

// 发送反向控制输入事件（kind: 0=Tap 1=Swipe 2=Key）
extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_sendInputNative(JNIEnv * /*env*/, jobject /*thiz*/,
                                                    jint fd, jint kind, jfloat a, jfloat b,
                                                    jfloat c, jfloat d, jlong extra) {
  return sglink_link_send_input(fd, static_cast<uint32_t>(kind), a, b, c, d,
                                static_cast<uint64_t>(extra));
}

// 经中继连接（跨网）：中继地址 + 房间号 + 设备身份 → 返回 fd
extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_openRelayNative(JNIEnv *env, jobject /*thiz*/,
                                                    jstring relay, jstring room,
                                                    jstring deviceId, jstring name) {
  if (relay == nullptr || room == nullptr || deviceId == nullptr) return -1;
  const char *relay_chars = env->GetStringUTFChars(relay, nullptr);
  const char *room_chars = env->GetStringUTFChars(room, nullptr);
  const char *id_chars = env->GetStringUTFChars(deviceId, nullptr);
  const char *name_chars = name != nullptr ? env->GetStringUTFChars(name, nullptr) : "";
  const int32_t fd = sglink_link_open_relay(relay_chars, room_chars, id_chars, name_chars);
  env->ReleaseStringUTFChars(relay, relay_chars);
  env->ReleaseStringUTFChars(room, room_chars);
  env->ReleaseStringUTFChars(deviceId, id_chars);
  if (name_chars != nullptr && name != nullptr) env->ReleaseStringUTFChars(name, name_chars);
  return fd;
}

// 启动 P2P 会话（caller=false 为被叫方）
extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_p2pListenNative(JNIEnv *env, jobject /*thiz*/,
                                                    jstring server, jstring room,
                                                    jstring deviceId, jstring name) {
  if (server == nullptr || room == nullptr || deviceId == nullptr) return -1;
  const char *server_chars = env->GetStringUTFChars(server, nullptr);
  const char *room_chars = env->GetStringUTFChars(room, nullptr);
  const char *id_chars = env->GetStringUTFChars(deviceId, nullptr);
  const char *name_chars = name != nullptr ? env->GetStringUTFChars(name, nullptr) : "";
  const int32_t handle = sglink_p2p_listen(server_chars, room_chars, id_chars, name_chars);
  env->ReleaseStringUTFChars(server, server_chars);
  env->ReleaseStringUTFChars(room, room_chars);
  env->ReleaseStringUTFChars(deviceId, id_chars);
  if (name_chars != nullptr && name != nullptr) env->ReleaseStringUTFChars(name, name_chars);
  return handle;
}

// 轮询 P2P 事件（返回格式与 linkPoll 一致）
extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_shell_SgLinkNative_p2pPollNative(JNIEnv *env, jobject /*thiz*/, jint handle) {
  uint32_t kind = 0;
  int32_t number = 0;
  char text[512] = {0};
  const int32_t rc = sglink_p2p_poll(handle, &kind, text, sizeof(text), &number);
  if (rc != 0) return nullptr;
  char buffer[600];
  std::snprintf(buffer, sizeof(buffer), "%u|%d|%s", kind, number, text);
  return env->NewStringUTF(buffer);
}

// P2P 发送聊天
extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_p2pSendChatNative(JNIEnv *env, jobject /*thiz*/,
                                                      jint handle, jstring sender,
                                                      jstring body) {
  if (body == nullptr) return -1;
  const char *body_chars = env->GetStringUTFChars(body, nullptr);
  const char *sender_chars = sender != nullptr ? env->GetStringUTFChars(sender, nullptr) : "";
  const int32_t rc = sglink_p2p_send_chat(
      handle, sender_chars, body_chars,
      static_cast<uint64_t>(std::chrono::duration_cast<std::chrono::milliseconds>(
                                std::chrono::system_clock::now().time_since_epoch())
                                .count()));
  if (sender_chars != nullptr && sender != nullptr) env->ReleaseStringUTFChars(sender, sender_chars);
  env->ReleaseStringUTFChars(body, body_chars);
  return rc;
}

// 关闭 P2P 会话
extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_p2pCloseNative(JNIEnv * /*env*/, jobject /*thiz*/,
                                                   jint handle) {
  return sglink_p2p_close(handle);
}

// 发送一条聊天消息（纯文本）
extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_sendChatNative(JNIEnv *env, jobject /*thiz*/,
                                                  jint fd, jstring sender, jstring body) {
  if (body == nullptr) return -1;
  const char *body_chars = env->GetStringUTFChars(body, nullptr);
  const char *sender_chars = sender != nullptr ? env->GetStringUTFChars(sender, nullptr) : "";
  const int32_t rc = sglink_link_send_chat(
      fd, sender_chars, body_chars,
      static_cast<uint64_t>(std::chrono::duration_cast<std::chrono::milliseconds>(
                                std::chrono::system_clock::now().time_since_epoch())
                                .count()));
  if (sender_chars != nullptr && sender != nullptr) env->ReleaseStringUTFChars(sender, sender_chars);
  env->ReleaseStringUTFChars(body, body_chars);
  return rc;
}

// 发送一帧镜像媒体数据（H.264 Annex-B）
extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_sendMediaNative(
    JNIEnv *env, jobject /*thiz*/, jint fd, jint codec, jint flags, jint width,
    jint height, jlong pts_ms, jbyteArray payload) {
  if (payload == nullptr) return -1;
  const jsize length = env->GetArrayLength(payload);
  if (length <= 0) return -1;
  jbyte *bytes = env->GetByteArrayElements(payload, nullptr);
  if (bytes == nullptr) return -1;
  const int32_t rc = sglink_link_send_media(
      fd, static_cast<uint32_t>(codec), static_cast<uint32_t>(flags),
      static_cast<uint16_t>(width), static_cast<uint16_t>(height),
      static_cast<uint64_t>(pts_ms), reinterpret_cast<const uint8_t *>(bytes),
      static_cast<size_t>(length));
  env->ReleaseByteArrayElements(payload, bytes, JNI_ABORT);
  return rc;
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkSendBattery(JNIEnv* /*env*/, jobject /*self*/, jint fd,
                                                   jint level, jboolean charging) {
  return sglink_link_send_battery(fd, static_cast<uint32_t>(level), charging ? 1u : 0u);
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_shell_SgLinkNative_linkPoll(JNIEnv* env, jobject /*self*/, jint fd) {
  uint32_t kind = 0;
  char text[512] = {0};
  int32_t number = 0;
  const int rc = sglink_link_poll(fd, &kind, text, sizeof(text), &number);
  if (rc != 0) return nullptr;
  char buffer[640];
  std::snprintf(buffer, sizeof(buffer), "%u|%d|%s", kind, number, text);
  return env->NewStringUTF(buffer);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkClose(JNIEnv* /*env*/, jobject /*self*/, jint fd) {
  return sglink_link_close(fd);
}

// --- Shell facade (com.sglink.shell.SgLinkNative) ------------------------

namespace {
std::string HexOf(const uint8_t* data, size_t len) {
  static const char* kChars = "0123456789abcdef";
  std::string out(len * 2, '\0');
  for (size_t i = 0; i < len; ++i) {
    out[2 * i] = kChars[data[i] >> 4];
    out[2 * i + 1] = kChars[data[i] & 0x0f];
  }
  return out;
}

bool BytesOf(const std::string& hex, uint8_t* out, size_t out_len) {
  if (hex.size() != out_len * 2) return false;
  auto nibble = [](char c) -> int {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
  };
  for (size_t i = 0; i < out_len; ++i) {
    const int hi = nibble(hex[2 * i]);
    const int lo = nibble(hex[2 * i + 1]);
    if (hi < 0 || lo < 0) return false;
    out[i] = static_cast<uint8_t>((hi << 4) | lo);
  }
  return true;
}

std::string DescribeDevice(SglinkDevice* device) {
  char id[33] = {0};
  uint8_t pubkey[32] = {0};
  uint8_t seed[32] = {0};
  if (sglink_device_id_hex(device, id, sizeof(id)) != 0) return {};
  if (sglink_device_public_key(device, pubkey, sizeof(pubkey)) != 0) return {};
  if (sglink_device_seed(device, seed, sizeof(seed)) != 0) return {};
  return std::string(id) + ":" + HexOf(pubkey, sizeof(pubkey)) + ":" + HexOf(seed, sizeof(seed));
}
}  // namespace

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_shell_SgLinkNative_version(JNIEnv* env, jobject /*self*/) {
  return env->NewStringUTF(sglink_ffi_version());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_shell_SgLinkNative_createDevice(JNIEnv* env, jobject /*self*/) {
  SglinkDevice* device = sglink_device_create();
  if (device == nullptr) return nullptr;
  const std::string description = DescribeDevice(device);
  sglink_device_destroy(device);
  if (description.empty()) return nullptr;
  return env->NewStringUTF(description.c_str());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_shell_SgLinkNative_deviceFromSeed(JNIEnv* env, jobject /*self*/, jstring seed_hex) {
  uint8_t seed[32];
  if (!BytesOf(JStringToStd(env, seed_hex), seed, sizeof(seed))) return nullptr;
  SglinkDevice* device = sglink_device_from_seed(seed);
  if (device == nullptr) return nullptr;
  const std::string description = DescribeDevice(device);
  sglink_device_destroy(device);
  if (description.empty()) return nullptr;
  return env->NewStringUTF(description.c_str());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_shell_SgLinkNative_sign(JNIEnv* env, jobject /*self*/, jstring seed_hex,
                                        jstring message_hex) {
  uint8_t seed[32];
  if (!BytesOf(JStringToStd(env, seed_hex), seed, sizeof(seed))) return nullptr;
  SglinkDevice* device = sglink_device_from_seed(seed);
  if (device == nullptr) return nullptr;
  const std::string message_text = JStringToStd(env, message_hex);
  std::string message;
  message.resize(message_text.size() / 2);
  if (!BytesOf(message_text, reinterpret_cast<uint8_t*>(message.data()), message.size())) {
    sglink_device_destroy(device);
    return nullptr;
  }
  uint8_t signature[64] = {0};
  const int rc = sglink_device_sign(device, reinterpret_cast<const uint8_t*>(message.data()),
                                    message.size(), signature, sizeof(signature));
  sglink_device_destroy(device);
  if (rc != 0) return nullptr;
  return env->NewStringUTF(HexOf(signature, sizeof(signature)).c_str());
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkSendNotification(JNIEnv* env, jobject /*self*/, jint fd,
                                                        jstring app, jstring title, jstring body,
                                                        jlong posted_at_ms) {
  const std::string app_text = JStringToStd(env, app);
  const std::string title_text = JStringToStd(env, title);
  const std::string body_text = JStringToStd(env, body);
  return sglink_link_send_notification(fd, app_text.c_str(), title_text.c_str(), body_text.c_str(),
                                       static_cast<uint64_t>(posted_at_ms));
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkSendFile(JNIEnv* env, jobject /*self*/, jint fd,
                                                jstring path) {
  const std::string path_text = JStringToStd(env, path);
  return sglink_link_send_file(fd, path_text.c_str());
}

// --- QUIC link (Rust id-based registry) ----------------------------------

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkQuicOpen(JNIEnv* env, jobject /*self*/, jstring host, jint port) {
  const std::string host_text = JStringToStd(env, host);
  return sglink_quic_open(host_text.c_str(), static_cast<uint16_t>(port));
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkQuicHandshake(JNIEnv* env, jobject /*self*/, jint id,
                                                     jint role, jstring device_id, jstring name) {
  const std::string id_hex = JStringToStd(env, device_id);
  const std::string dev_name = JStringToStd(env, name);
  return sglink_quic_handshake(id, static_cast<uint32_t>(role), id_hex.c_str(), dev_name.c_str());
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkQuicSendClipboard(JNIEnv* env, jobject /*self*/, jint id,
                                                         jstring text) {
  const std::string value = JStringToStd(env, text);
  return sglink_quic_send_clipboard(id, value.c_str());
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkQuicSendBattery(JNIEnv* /*env*/, jobject /*self*/, jint id,
                                                       jint level, jboolean charging) {
  return sglink_quic_send_battery(id, static_cast<uint32_t>(level), charging ? 1u : 0u);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkQuicSendNotification(JNIEnv* env, jobject /*self*/, jint id,
                                                             jstring app, jstring title, jstring body) {
  const std::string app_text = JStringToStd(env, app);
  const std::string title_text = JStringToStd(env, title);
  const std::string body_text = JStringToStd(env, body);
  return sglink_quic_send_notification(id, app_text.c_str(), title_text.c_str(), body_text.c_str(), 0);
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_sglink_shell_SgLinkNative_linkQuicPoll(JNIEnv* env, jobject /*self*/, jint id) {
  uint32_t kind = 0;
  char text[512] = {0};
  int32_t number = 0;
  const int rc = sglink_quic_poll(id, &kind, text, sizeof(text), &number);
  if (rc != 0) return nullptr;
  char buffer[640];
  std::snprintf(buffer, sizeof(buffer), "%u|%d|%s", kind, number, text);
  return env->NewStringUTF(buffer);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_sglink_shell_SgLinkNative_linkQuicClose(JNIEnv* /*env*/, jobject /*self*/, jint id) {
  return sglink_quic_close(id);
}
