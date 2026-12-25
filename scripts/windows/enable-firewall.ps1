# SPDX-License-Identifier: AGPL-3.0-or-later
# SgLink Windows 防火墙放行（需管理员权限）
# 放行：TCP 19222（互联）、UDP 1716（发现）、UDP 19223（QUIC）
#
# 用法（管理员 PowerShell）：
#   powershell -ExecutionPolicy Bypass -File scripts\windows\enable-firewall.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\windows\enable-firewall.ps1 -ExePath "E:\path\crossdesk.exe"

param(
    [string]$ExePath = "",
    [int[]]$TcpPorts = @(19222),
    [int[]]$UdpPorts = @(1716, 19223)
)

$ErrorActionPreference = "Stop"

# 管理员检测（PowerShell 5.1 / 7 均可用，避免跨行括号解析问题）
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
$isAdmin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) {
    Write-Host "请以管理员身份运行 PowerShell（右键 -> 以管理员身份运行）" -ForegroundColor Red
    exit 1
}

function Allow-SgLinkPort {
    param([string]$Protocol, [int]$Port)
    $name = "SgLink $Protocol $Port"
    & netsh advfirewall firewall delete rule name="$name" 2>$null | Out-Null
    if ($ExePath -ne "") {
        & netsh advfirewall firewall add rule name="$name" dir=in action=allow `
            protocol=$Protocol localport=$Port program="$ExePath" profile=any | Out-Null
    } else {
        & netsh advfirewall firewall add rule name="$name" dir=in action=allow `
            protocol=$Protocol localport=$Port profile=any | Out-Null
    }
    if ($LASTEXITCODE -eq 0) {
        Write-Host "已放行 $Protocol $Port" -ForegroundColor Green
    } else {
        Write-Host "放行失败：$Protocol $Port（错误码 $LASTEXITCODE）" -ForegroundColor Yellow
    }
}

foreach ($port in $TcpPorts) { Allow-SgLinkPort -Protocol "TCP" -Port $port }
foreach ($port in $UdpPorts) { Allow-SgLinkPort -Protocol "UDP" -Port $port }

Write-Host ""
Write-Host "完成。若手机仍连不上：确认两台设备在同一 Wi-Fi（路由器未开启 AP 隔离），"
Write-Host "并检查 Windows 网络配置为「专用网络」。"
