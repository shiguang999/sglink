// SPDX-License-Identifier: AGPL-3.0-or-later
// Android JNI bridge over the SgLink C ABI (M1 skeleton).
#include <jni.h>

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
