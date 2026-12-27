# Android 全量客户端（远程控制 + 互联）方案

> 现状：`apps/android-shell` 是自研的**精简壳**（互联事件 + 文件 + QUIC 按钮），UI 只有按钮和日志。
> 目标：复用仓库内 CrossDesk Android 控制器 App（`client/apps/android`，带完整远程桌面 UI），
> 叠加 SgLink 的 Rust 核心（身份/票据/互联）。

## 1. 为什么直接复用 `client/apps/android`

该目录是 CrossDesk 的 Android 主控端（远程控制 UI：设备列表、画面、键鼠、剪贴板、文件浏览等），
已在 `third_party/ATTRIBUTION.md` 登记来源；SgLink 的品牌与包名（`com.sglink.*`）由
`scripts/apply-branding.py` 套用。它解决「页面太简陋」的问题，且天然支持远程控制。

## 2. 构建依赖（已装/待装）

| 组件 | 状态 |
|---|---|
| Android Studio + JBR | ✅ 已装 |
| SDK platform **android-36** / build-tools **36.0.0** / NDK **28.2.13676358** | 正在通过 sdkmanager 安装（用户已授权 SDK 安装） |
| Gradle 9.9.0（wrapper 自动下载） | ⬜ 首次构建时下载约 200MB |
| Rust `aarch64-linux-android` + `x86_64-linux-android` | ✅ 已装 |

```bash
cd client/apps/android
echo "sdk.dir=$HOME/Library/Android/sdk" > local.properties
JAVA_HOME="$HOME/Applications/Android Studio.app/Contents/jbr/Contents/Home" \
  ./gradlew :app:assembleDebug
# 产物：app/build/outputs/apk/debug/app-debug.apk
```

## 3. 与 SgLink 核心整合（分步）

1. **身份/票据**：把 `packages/platform/sglink-ffi` 的 `libsglink_ffi.so` 打进 `app/src/main/jniLibs/<abi>/`，
   通过 `System.loadLibrary("sglink_ffi")` 调用（JNI 声明见 `bindings/android/jni/sglink_jni.cpp`）。
2. **互联面板**：在设备列表页加「互联」入口，复用 `LinkService` 思路（TCP/QUIC 双通道）：
   - 通知镜像：`NotificationListenerService`（已在精简壳验证）
   - 剪贴板：`ClipboardManager` 双向
   - 文件：SAF 选择 → `sglink_link_send_file`
3. **远程控制**：CrossDesk 原有 MiniRTC 通道保持不变；SgLink 只负责「互联」旁路通道。
4. **品牌/包名**：`scripts/apply-branding.py` → `com.sglink.android`。

## 4. 里程碑

- M1：`assembleDebug` 成功，安装到模拟器，原有远程控制功能可用（不改 UI）
- M2：加「互联」Tab（通知/剪贴板/文件/电量），走 SgLink Rust 核心
- M3：QUIC 通道切换开关 + 真机验证

## 5. 风险

- CrossDesk Android 使用 **AGP 9.1 / Gradle 9.9 / compileSdk 36 / NDK 28**，与已装的 34/NDK26 不兼容；本机正在补装
- Native 依赖（MiniRTC/WebRTC 预编译库）体积大，首次构建需下载依赖，耗时长
- 若构建受阻，回退方案：保留精简壳，仅把 UI 换成 Slint/Compose 自绘面板（交互仍有限）
