// SPDX-License-Identifier: AGPL-3.0-or-later
// 单模块 Gradle 工程：AGP 负责 aapt2 / dex / 对齐 / 签名；原生代码全部来自 Rust。
plugins {
    id("com.android.application") version "9.1.0"
}

android {
    namespace = "com.sglink.android"
    compileSdk = 36
    ndkVersion = "30.0.16248370" // NDK r30：Skia 0.157 预编译库需要 r30 的 libc++（否则 __hash_memory 启动崩溃）

    defaultConfig {
        applicationId = "com.sglink.android"
        minSdk = 26 // Slint Android 后端要求 API 26+
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"

        ndk {
            // x86_64 = 本机 Pixel_3a_API_34 模拟器；arm64-v8a = 真机。
            // 未构建的 ABI 不会出现在 APK 中（jniLibs 目录按实际产物打包）。
            abiFilters += listOf("x86_64", "arm64-v8a")
        }
    }

    buildTypes {
        debug {
            isMinifyEnabled = false
        }
        release {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
