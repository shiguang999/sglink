// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink Android：只做 APK 打包（Rust cdylib 由 scripts/build-android-rust.sh 用 NDK 编译，
// 产物拷贝到 src/main/jniLibs/<abi>/libsglink_android.so）。本工程没有 Java/Kotlin 源码，
// Activity 是 android.app.NativeActivity，Rust 侧入口为 android_main。
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "sglink-android"
