# Android APK 兼容性问题与修复（2026-12-08）

## 现象

真机安装 APK 后无法启动（模拟器正常）。

## 根因：classes.dex 版本与 Android 版本不匹配

| 项 | 值 |
|---|---|
| APK 内 `classes.dex` 版本 | **dex 037**（旧的 035/037 = Java 8 字节码目标）|
| Android 支持的 dex 版本 | Android 8.0+（API 26+）**只支持 038/039**；Android 7.x（API 24/25）支持 037 |

构建脚本原用 `javac -source 17 -target 17`（class 61 / Java 17）→ `d8` 生成**较新的 dex（038/039）**，
在部分旧系统 / 部分 ROM 的校验更严格时会拒绝；反之若目标是 dex 037，则 Android 8+ 无法加载。

**修复**：统一用 `javac -source 8 -target 8`（class 52）→ `d8 --min-api 24` 产出 dex **038**，
同时兼容 Android 7.0+（minSdk 24）。当前 `dist/mobile/sglink-android-arm64.apk` 已是该配置，
并在模拟器（Android 14）安装启动、JNI 身份正常。

## 真机排查清单

1. 安装：
   ```bash
   adb install -r dist/mobile/sglink-android-arm64.apk
   ```
   若报 `INSTALL_FAILED_NO_MATCHING_ABIS` → 手机是 32 位 ARM（本项目只出 64 位包）
2. 启动崩溃看日志：
   ```bash
   adb logcat -b crash | tail -40
   adb logcat -s SgLinkShell AndroidRuntime | tail -40
   ```
3. 常见原因与处理：

| 日志现象 | 原因 | 处理 |
|---|---|---|
| `dlopen failed: library "libc++_shared.so" not found` | APK 未打包 C++ 运行库 | 使用最新包（已内置 `lib/libc++_shared.so`） |
| `dlopen failed: library "libsglink_jni.so" not found` | ABI 不匹配 | 确认手机为 arm64-v8a（`adb shell getprop ro.product.cpu.abi`） |
| `UnsatisfiedLinkError: No implementation found for ... SgLinkNative` | 安装的是旧版 APK（JNI 未更新） | 卸载重装：`adb uninstall com.sglink.shell` 后安装新包 |
| `ClassNotFoundException` / 启动即闪退 | dex 版本或 ROM 兼容问题 | 使用 `-source 8 -target 8` 构建的新包 |
| `INSTALL_FAILED_UPDATE_INCOMPATIBLE` | 签名与已装版本不同 | `adb uninstall com.sglink.shell` 后重装 |

4. 验证安装成功：
   ```bash
   adb shell pm list packages | grep sglink
   adb shell am start -n com.sglink.shell/.MainActivity
   adb logcat -s SgLinkShell   # 期望看到 "SgLink Android shell ready" 与 ffi version
   ```

## 构建配置（当前）

`scripts/build-android-apk.sh`：
- `javac -source 8 -target 8`（class 52）
- `d8 --min-api 24 --release` → dex 038
- 双 ABI：`lib/arm64-v8a` + `lib/x86_64`，均含 `libsglink_jni.so` 与 `libc++_shared.so`
- `AndroidManifest`：minSdk 24 / targetSdk 34
