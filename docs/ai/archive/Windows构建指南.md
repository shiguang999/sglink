# SgLink Windows 构建指南（在 Windows 机器上执行）

> 说明：本仓库开发机是 macOS，**无法交叉编译 Windows 桌面客户端**（MSVC + Slint + SDL3 + MiniRTC）。
> 在 Windows 上按下面步骤即可产出安装包；整个过程一条命令（`scripts/build-windows.ps1`）。

## 1. 安装依赖（一次性）

| 组件 | 说明 |
|---|---|
| Git for Windows | 拉代码 |
| Visual Studio 2022 Build Tools | 勾选「使用 C++ 的桌面开发」+ Windows 10/11 SDK |
| Rust（MSVC toolchain） | https://rustup.rs ，`rustup default stable-x86_64-pc-windows-msvc` |
| xmake | `winget install xmake` 或 https://xmake.io 安装包 |
| NSIS（可选，做安装包） | `winget install NSIS.NSIS`；不做安装包可用便携版 zip |

## 2. 构建（一条命令）

```powershell
git clone https://gitee.com/weixy0719/sglink.git
cd sglink
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Version v0.1.0-m1
```

脚本会依次：
1. `cargo build --release -p sglink-ffi` → 生成 `target\release\sglink_ffi.dll`（Rust 核心）
2. `xmake f -m release -a x64 -p windows -y && xmake build crossdesk` → 生成客户端
3. 把 `sglink_ffi.dll` 复制到客户端产物目录（程序启动时 dlopen 它）
4. 可选：调用 `client\apps\desktop\scripts\windows\pkg.ps1` 打 NSIS 安装包 / 便携 zip

## 3. 产物位置

```
client\build\windows\x86_64\release\crossdesk.exe
client\build\windows\x86_64\release\sglink_ffi.dll
dist\windows\sglink-win-x64-portable-v0.1.0-m1.zip        （便携版，若装了 NSIS 也有 setup.exe）
```

## 4. 手动步骤（与脚本等价）

```powershell
# Rust 核心
cargo build --release -p sglink-ffi

# 客户端
cd client
xmake f -m release -a x64 -p windows -y
xmake build crossdesk
cd ..

# 复制 DLL 到 exe 同目录
copy target\release\sglink_ffi.dll client\build\windows\x86_64\release\

# 打包（可选）
powershell -ExecutionPolicy Bypass -File client\apps\desktop\scripts\windows\pkg.ps1 `
  -Version v0.1.0-m1 -Arch x64
```

## 5. 运行与互联

```powershell
# 启动客户端（有界面）
client\build\windows\x86_64\release\crossdesk.exe

# 只做互联调试（PC 监听，手机连入）——设置环境变量后启动
$env:SGLINK_LINK_LISTEN="1"; $env:SGLINK_LINK_PORT="19222"; $env:SGLINK_DISCOVERY="1"
client\build\windows\x86_64\release\crossdesk.exe

# 外拨手机/其他设备
$env:SGLINK_LINK_PEER="192.168.1.50:19222"
```

手机端：安装 `dist/mobile/sglink-android-arm64.apk`，App 里填 Windows 机器的局域网 IP + 端口 19222。

## 6. 常见问题

| 现象 | 处理 |
|---|---|
| `xmake` 报找不到 MSVC | 用「x64 Native Tools Command Prompt for VS 2022」打开终端再执行 |
| 启动报缺少 `sglink_ffi.dll` | 执行第 4 步的 copy；或 `set SGLINK_FFI_DIR=<dll所在目录>` |
| 缺少 VC++ 运行库 | 安装 [VC++ 2015-2022 Redistributable x64](https://aka.ms/vs/17/release/vc_redist.x64.exe) |
| 防火墙拦截 | 允许 crossdesk.exe 通过专用网络（互联需要 19222/TCP、1716/UDP） |
