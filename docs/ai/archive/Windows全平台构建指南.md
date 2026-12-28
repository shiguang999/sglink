# 在 Windows 上一键构建 SgLink 全平台产物

> 适用：一台 Windows 11 机器从零构建 **Windows 客户端 + Android APK +（可选）鸿蒙 HAP**。
> iOS 必须在 macOS + Xcode 上构建；Linux 建议用 Docker 或 WSL。

## 0. 环境准备（一次性，约 30–60 分钟）

| 组件 | 安装方式 | 用途 |
|---|---|---|
| Git | https://git-scm.com | 拉代码 |
| Visual Studio 2022 Build Tools | 勾「使用 C++ 的桌面开发」+ Windows SDK | Windows 客户端 |
| Rust MSVC | `winget install Rustlang.Rustup` → `rustup default stable-x86_64-pc-windows-msvc` | Rust 核心 |
| xmake 3.1+ | `winget install xmake` | 客户端构建 |
| JDK 17+ | `winget install Microsoft.OpenJDK.17` | Android 打包 |
| Android SDK | `winget install Google.AndroidStudio`（或独立 cmdline-tools） | APK |
| Android NDK 26.x | SDK Manager → SDK Tools → NDK (Side by side) | JNI 编译 |
| NSIS（可选） | `winget install NSIS.NSIS` | Windows 安装包 |
| DevEco Studio（可选） | 华为下载页 | 鸿蒙 HAP |

Rust 所需的 Android 目标：

```powershell
rustup target add aarch64-linux-android x86_64-linux-android
```

Android 环境变量（加入系统环境变量，或每次会话设置）：

```powershell
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:ANDROID_SDK_ROOT = $env:ANDROID_HOME
```

SDK 需要组件（SDK Manager 勾选或命令行）：

```powershell
& "$env:ANDROID_HOME\cmdline-tools\latest\bin\sdkmanager.bat" "platform-tools" "platforms;android-34" "build-tools;34.0.0" "ndk;26.1.10909125"
```

## 1. Windows 客户端（exe + DLL）

```powershell
git clone https://gitee.com/weixy0719/sglink.git
cd sglink
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Version v0.1.0-m1
```

产物：
```
client\build\windows\x86_64\release\crossdesk.exe
client\build\windows\x86_64\release\sglink_ffi.dll
dist\windows\sglink-win-x64-portable-v0.1.0-m1.zip   （装了 NSIS 则还有 setup.exe）
```

## 2. Android APK（真机）

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-android-apk.ps1
```

产物：`dist\mobile\sglink-android-arm64.apk`（arm64-v8a + x86_64 双 ABI，含 TCP+QUIC、通知/剪贴板/文件互联）

安装：

```powershell
adb install -r dist\mobile\sglink-android-arm64.apk
adb logcat -s SgLinkShell
```

## 3. 鸿蒙 HAP（可选，需 DevEco Studio）

```powershell
# 1) 未签名 HAP：DevEco 打开 bindings\harmony\app → Build → Build Hap(s)
# 2) 自签：需要 hdc + DevEco 自带签名工具
hdc shell bm get --udid
# Windows 版签名脚本等价于 scripts/sign-harmony-hap.sh 的步骤（见 docs/ai/archive/鸿蒙签名步骤.md）
```

> Windows 上 `hap-sign-tool.jar` 位于 `DevEco-Studio\sdk\default\openharmony\toolchains\lib\`，
> 用 `java -jar` 执行同样的 5 步（生成密钥对 → CSR → 应用证书 → profile → sign-app）。

## 4. Linux 客户端（Windows 上两种方式）

```powershell
# 方式 A：Docker Desktop + 仓库脚本
WSL 内：bash scripts/build-linux-docker.sh

# 方式 B：WSL2 Ubuntu 直接构建
wsl --install -d Ubuntu
```

## 5. iOS

必须在 macOS：`./bindings/ios/build.sh`（xcframework）+ Xcode 工程。

## 6. 常见问题

| 现象 | 处理 |
|---|---|
| `cargo` 找不到 MSVC link.exe | 用「x64 Native Tools Command Prompt」执行，或安装 VS Build Tools |
| `xmake` 报找不到 x64 工具链 | 同上；xmake 需要 cl/msvc 环境 |
| APK 安装后闪退 | `adb logcat -b crash`；见 `docs/ai/archive/Android-API兼容性问题.md` |
| NDK 版本不符 | 用 26.1.10909125（与脚本一致）；其他版本改脚本里的路径 |
| 真机连不上 PC | 同一 Wi-Fi；Windows 防火墙放行 crossdesk.exe（TCP 19222、UDP 1716/19223） |
| `adb` 找不到 | `%LOCALAPPDATA%\Android\Sdk\platform-tools` 加入 PATH |
