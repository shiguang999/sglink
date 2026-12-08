# SgLink Windows 防火墙放行（以管理员身份运行）
# 用途：手机/其他设备连入本机互联通道（TCP 19222）、发现广播（UDP 1716）、QUIC（UDP 19223）
#
# 用法（管理员 PowerShell）：
#   powershell -ExecutionPolicy Bypass -File scripts\windows\enable-firewall.ps1
param(
  [string]$ExePath = "",
  [int[]]$TcpPorts = @(19222),
  [int[]]$UdpPorts = @(1716, 19223)
)
$ErrorActionPreference = "Stop"
if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)) {
  Write-Error "请以管理员身份运行 PowerShell（右键 → 以管理员身份运行）"
}

function Allow-Port([string]$proto, [int]$port) {
  $name = "SgLink $proto $port"
  netsh advfirewall firewall delete rule name="$name" | Out-Null
  if ($ExePath) {
    netsh advfirewall firewall add rule name="$name" dir=in action=allow `
      protocol=$proto localport=$port program="$ExePath" profile=private | Out-Null
  } else {
    netsh advfirewall firewall add rule name="$name" dir=in action=allow `
      protocol=$proto localport=$port profile=private | Out-Null
  }
  Write-Host "已放行 $proto $port"
}

foreach ($p in $TcpPorts) { Allow-Port "TCP" $p }
foreach ($p in $UdpPorts) { Allow-Port "UDP" $p }
Write-Host "完成。若手机仍连不上，检查两台设备是否在同一 Wi-Fi（且路由器未开启 AP 隔离）。"
