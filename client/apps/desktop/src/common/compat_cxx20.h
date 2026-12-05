// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink: GCC 10 / C++17 兼容层。
// 上游部分代码使用了 C++20 的 std::string_view::starts_with/ends_with，
// 但当前 Linux 构建镜像为 GCC 10（libstdc++ 未实现这两个成员）。
// 这里提供等价自由函数，构建脚本 scripts/patch-gcc10-compat.py 会把调用改到此处。
#pragma once

#include <string_view>

namespace crossdesk::compat {

inline bool starts_with(std::string_view s, std::string_view prefix) {
  return s.size() >= prefix.size() && s.compare(0, prefix.size(), prefix) == 0;
}
inline bool starts_with(std::string_view s, char c) {
  return !s.empty() && s.front() == c;
}
inline bool ends_with(std::string_view s, std::string_view suffix) {
  return s.size() >= suffix.size() &&
         s.compare(s.size() - suffix.size(), suffix.size(), suffix) == 0;
}
inline bool ends_with(std::string_view s, char c) {
  return !s.empty() && s.back() == c;
}

}  // namespace crossdesk::compat
