# SPDX-License-Identifier: AGPL-3.0-or-later
# Android NDK 构建：libsglink_jni.so = JNI 桥 + libsglink_ffi.a
cmake_minimum_required(VERSION 3.20)
project(sglink_jni CXX)

set(CMAKE_CXX_STANDARD 17)
add_library(sglink_jni SHARED jni/sglink_jni.cpp)
target_include_directories(sglink_jni PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../../crates/platform/sglink-ffi/include")
# 先执行 cargo build --release -p sglink-ffi --target <android-target> 并把 .a 放到 libs/
target_link_libraries(sglink_jni PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/libs/${ANDROID_ABI}/libsglink_ffi.a" log)
