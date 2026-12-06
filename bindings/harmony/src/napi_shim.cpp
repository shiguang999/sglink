// SPDX-License-Identifier: AGPL-3.0-or-later
// 鸿蒙 NAPI bridge over the SgLink C ABI (M1 skeleton).
// 需 DevEco/OH SDK 的 napi/native_api.h 才能编译。
#include <string>

#include "napi/native_api.h"
#include "sglink.h"

namespace {
napi_value MakeString(napi_env env, const char* value) {
  napi_value out = nullptr;
  napi_create_string_utf8(env, value != nullptr ? value : "", NAPI_AUTO_LENGTH, &out);
  return out;
}

napi_value GetVersion(napi_env env, napi_callback_info /*info*/) {
  return MakeString(env, sglink_ffi_version());
}

napi_value CreateDevice(napi_env env, napi_callback_info /*info*/) {
  SglinkDevice* device = sglink_device_create();
  if (device == nullptr) return MakeString(env, "");
  char id[33] = {0};
  if (sglink_device_id_hex(device, id, sizeof(id)) != 0) {
    sglink_device_destroy(device);
    return MakeString(env, "");
  }
  // TODO(M1): 把 device 句柄与 ArkTS 对象生命周期绑定；骨架阶段返回 device id。
  return MakeString(env, id);
}

napi_value Init(napi_env env, napi_value exports) {
  napi_property_descriptor desc[] = {
      {"getVersion", nullptr, GetVersion, nullptr, nullptr, nullptr, napi_default, nullptr},
      {"createDevice", nullptr, CreateDevice, nullptr, nullptr, nullptr, napi_default, nullptr},
  };
  napi_define_properties(env, exports, sizeof(desc) / sizeof(desc[0]), desc);
  return exports;
}
}  // namespace

static napi_module sglinkModule = {
    1,
    0,
    nullptr,
    Init,
    "sglink_napi",
    nullptr,
};

extern "C" __attribute__((constructor)) void RegisterSgLinkModule() {
  napi_module_register(&sglinkModule);
}
