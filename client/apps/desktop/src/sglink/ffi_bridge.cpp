// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink: dlopen/LoadLibrary based binding to the Rust core (libsglink_ffi).
//
// The library is looked up next to the executable first, then in the system
// library path. Building the Rust core is independent from the C++ build; a
// missing library degrades gracefully (FfiAvailable() == false).

#include "sglink/ffi_bridge.h"

#include <filesystem>
#include <mutex>
#include <string>
#include <vector>

#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#include <unistd.h>
#endif

namespace crossdesk::sglink {
namespace {

using VersionFn = const char* (*)();

std::once_flag g_load_once;
void* g_handle = nullptr;
VersionFn g_version_fn = nullptr;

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
  if (g_version_fn == nullptr) {
#ifdef _WIN32
    FreeLibrary(reinterpret_cast<HMODULE>(g_handle));
#else
    dlclose(g_handle);
#endif
    g_handle = nullptr;
  }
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

}  // namespace crossdesk::sglink
