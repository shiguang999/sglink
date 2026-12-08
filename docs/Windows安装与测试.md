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

## 5. 常见问题

| 现象 | 处理 |
|---|---|
| 双击无反应 / 闪退 | 用 PowerShell 运行看报错；确认 `sglink_ffi.dll` 与 exe 同目录 |
| 提示 `sglink_ffi.dll not found` | 从 zip 完整解压（不要只拿 exe） |
| 手机连不上 | 同一 Wi-Fi；防火墙放行；确认 PC 显示 `listening ... tcp/19222` |
| 端口被占 | 改 `SGLINK_LINK_PORT`（手机 App 里同步改端口） |
| 显示 Buttons 但画面黑 | 远程控制需要被控端在线 + 信令服务器；先用互联通道验证链路 |
