# SPDX-License-Identifier: AGPL-3.0-or-later
# 鸿蒙 native 构建：libsglink_napi.so = NAPI shim + libsglink_ffi.a
cmake_minimum_required(VERSION 3.5)
project(sglink_napi CXX)

set(CMAKE_CXX_STANDARD 17)
add_library(sglink_napi SHARED src/napi_shim.cpp)
target_include_directories(sglink_napi PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../../crates/platform/sglink-ffi/include")
target_link_libraries(sglink_napi PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/libs/${OHOS_ARCH}/libsglink_ffi.a")
