# SgLink HarmonyOS native 库：把预编译的 Rust NAPI 模块作为 imported 目标，
# 由 hvigor 的 externalNativeOptions 编译流程一起打包进 HAP。
cmake_minimum_required(VERSION 3.5.0)
project(sglink_napi_import)

# app/entry/src/main/cpp -> app/entry/src/main/libs
set(SGLINK_NAPI_LIB "${CMAKE_CURRENT_SOURCE_DIR}/../libs/arm64-v8a/libsglink_napi.so")
if(NOT EXISTS "${SGLINK_NAPI_LIB}")
  message(FATAL_ERROR "missing prebuilt NAPI lib: ${SGLINK_NAPI_LIB}")
endif()

add_library(sglink_napi SHARED IMPORTED)
set_target_properties(sglink_napi PROPERTIES IMPORTED_LOCATION "${SGLINK_NAPI_LIB}")

add_library(entry_native SHARED sglink_native_stub.c)
target_link_libraries(entry_native PUBLIC sglink_napi)
