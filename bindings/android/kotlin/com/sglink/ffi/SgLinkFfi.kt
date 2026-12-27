// SPDX-License-Identifier: AGPL-3.0-or-later
package com.sglink.ffi

/**
 * Kotlin 侧对 `libsglink_jni.so` 的薄封装（M1 骨架）。
 * 真正的会话/票据 API 与 crates/platform/sglink-ffi/include/sglink.h 一一对应。
 */
object SgLinkFfi {
    init {
        System.loadLibrary("sglink_jni")
    }

    /** FFI 版本，例如 "0.2.0"。 */
    external fun version(): String

    /** 生成新的设备身份，返回 device id（hex）。 */
    external fun createDevice(): String

    /** 用 32 字节种子恢复设备身份，返回 device id（hex）。 */
    external fun deviceFromSeed(seed: ByteArray): String

    /** 导出设备种子（调用方应存入 Android Keystore/加密存储）。 */
    external fun deviceSeed(deviceId: String): ByteArray?

    /** 签名消息，返回 64 字节签名。 */
    external fun sign(deviceId: String, message: ByteArray): ByteArray?
}
