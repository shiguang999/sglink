# Windows 包使用与测试（GitHub Actions 构建产物）

> 产物来自 CI（windows-2022 runner）：`sglink-windows-x64` artifact，内含 `crossdesk.exe` + `sglink_ffi.dll` + 依赖。
> 下载：GitHub → Actions → `windows-build` → 最近一次成功 run → 页面底部 **Artifacts** → `sglink-windows-x64`。

## 1. 解压与检查

```powershell
Expand-Archive sglink-windows-x64.zip -DestinationPath sglink-win
cd sglink-win
Get-ChildItem | Select-Object Name, Length
# 关键文件：
#   crossdesk.exe       客户端
#   sglink_ffi.dll      Rust 核心（必须与 exe 同目录）
```

## 2. 运行

```powershell
.\crossdesk.exe
```

- 首次运行 Windows 防火墙会弹窗：**允许专用网络**（互联需要 TCP 19222 / UDP 1716 / UDP 19223）
- 若提示缺少 VC++ 运行库：安装 [VC++ 2015-2022 x64](https://aka.ms/vs/17/release/vc_redist.x64.exe)

## 2.5 界面：互联 / 远程双入口

主窗口工具栏（ID mode / IP mode / DeskHub 同一行）右侧有「**互联**」按钮，点开后是独立的「SgLink 互联」窗口：

| 区域 | 内容 |
|---|---|
| 状态 | 监听中 · TCP 19222 / 未监听；已连接设备；已接收事件数 |
| 按钮 | 启动/停止互联监听、放行防火墙、使用说明 |
| 日志 | 最近 50 条（连接、剪贴板、通知、电量） |

「ID mode / IP mode」那一组是**远程控制**通道（CrossDesk，默认端口 52888）；
「互联」是**通知/剪贴板/文件/电量**通道（TCP 19222 / UDP 19223 / UDP 1716）。

## 3. 互联测试（手机 ↔ PC）

```powershell
# PC 作为监听端（手机连入）
$env:SGLINK_LINK_LISTEN="1"
$env:SGLINK_LINK_PORT="19222"
$env:SGLINK_DISCOVERY="1"
.\crossdesk.exe
```

手机安装 `sglink-android-arm64.apk` → App 填 **PC 的局域网 IP** + `19222` → 点「启动链路」。

期望日志（客户端日志目录 `%USERPROFILE%\.cache\SgLink\logs\crossdesk.log`）：
```
SgLink link: listening for phones on tcp/19222
SgLink link: incoming link from 192.168.x.x:xxxxx
SgLink link: inbound handshake ok (...)
SgLink link: battery from peer: level=...
SgLink link: clipboard from peer: ...
SgLink link: notification from peer: ...
```

## 4. 远程控制（CrossDesk 功能）

同一客户端内：输入对方设备 ID + 密码 → Connect（与 Linux 端一致；需同一信令服务器）。

## 4.5 日志位置（排查必看）

| 文件 | 路径 |
|---|---|
| 主日志 | `%LOCALAPPDATA%\SgLink\logs\crossdesk.log` |
| **互联日志** | `%LOCALAPPDATA%\SgLink\logs\interconnect.log` |
| 便携版（exe 目录有 cache/logs） | `<exe目录>\logs\crossdesk.log` |

PowerShell 过滤互联关键字：
```powershell
Get-Content "$env:LOCALAPPDATA\SgLink\logs\interconnect.log" -Tail 50
Select-String -Path "$env:LOCALAPPDATA\SgLink\logs\crossdesk.log" -Pattern "SgLink link"
```

## 5. 常见问题

| 现象 | 处理 |
|---|---|
| 双击无反应 / 闪退 | 用 PowerShell 运行看报错；确认 `sglink_ffi.dll` 与 exe 同目录 |
| 提示 `sglink_ffi.dll not found` | 从 zip 完整解压（不要只拿 exe） |
| 手机连不上 | 同一 Wi-Fi；防火墙放行；确认 PC 显示 `listening ... tcp/19222` |
| 端口被占 | 改 `SGLINK_LINK_PORT`（手机 App 里同步改端口） |
| 显示 Buttons 但画面黑 | 远程控制需要被控端在线 + 信令服务器；先用互联通道验证链路 |
