# SPDX-License-Identifier: AGPL-3.0-or-later
# SgLink Windows 构建脚本（在 Windows 上执行）
#
# 用法：
#   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Version v0.1.0-m1
#   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Version v0.1.0-m1 -Portable
param(
  [string]$Version = "v0.1.0-m1",
  [ValidateSet("x64", "x86")] [string]$Arch = "x64",
  [switch]$Portable,
  [switch]$SkipPackage
)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Require([string]$Cmd, [string]$Hint) {
  if (-not (Get-Command $Cmd -ErrorAction SilentlyContinue)) {
    throw "缺少命令 '$Cmd'。$Hint"
  }
}

Write-Host ">> 检查工具链"
Require "cargo" "安装 Rust：https://rustup.rs"
Require "xmake" "安装 xmake：winget install xmake"
cargo --version
xmake --version

Write-Host ">> 1/4 构建 Rust 核心（sglink_ffi.dll）"
cargo build --release -p sglink-ffi
$dll = Join-Path $Root "target\release\sglink_ffi.dll"
if (-not (Test-Path $dll)) { throw "未找到 $dll" }

Write-Host ">> 2/4 构建 Windows 客户端（xmake）"
Push-Location (Join-Path $Root "client")
try {
  xmake f -m release -a $Arch -p windows -y
  xmake build crossdesk
} finally {
  Pop-Location
}

$releaseDir = Join-Path $Root "client\build\windows\$Arch\release"
$exe = Join-Path $releaseDir "crossdesk.exe"
if (-not (Test-Path $exe)) { throw "未找到 $exe（构建失败？）" }

Write-Host ">> 3/4 复制 Rust 核心 DLL 到产物目录"
Copy-Item $dll (Join-Path $releaseDir "sglink_ffi.dll") -Force

Write-Host ">> 4/4 打包"
$distDir = Join-Path $Root "dist\windows"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
if ($SkipPackage) {
  Write-Host "跳过打包（-SkipPackage）"
} elseif (Get-Command makensis -ErrorAction SilentlyContinue) {
  $pkg = Join-Path $Root "client\apps\desktop\scripts\windows\pkg.ps1"
  $args = @("-Version", $Version, "-Arch", $Arch)
  if ($Portable) { $args += "-Portable" }
  & powershell -ExecutionPolicy Bypass -File $pkg @args
} else {
  Write-Host "未安装 NSIS，生成便携 zip"
  $zip = Join-Path $distDir "sglink-win-$Arch-portable-$Version.zip"
  if (Test-Path $zip) { Remove-Item $zip -Force }
  Compress-Archive -Path (Join-Path $releaseDir "*") -DestinationPath $zip
  Write-Host ">> 便携包：$zip"
}

Write-Host ""
Write-Host "完成："
Write-Host "  exe : $exe"
Write-Host "  dll : $(Join-Path $releaseDir 'sglink_ffi.dll')"
if (Test-Path $distDir) { Get-ChildItem $distDir | ForEach-Object { Write-Host "  pkg : $($_.FullName)" } }
Write-Host ""
Write-Host "互联测试（手机连入 PC）："
Write-Host '  $env:SGLINK_LINK_LISTEN="1"; $env:SGLINK_LINK_PORT="19222"; & "'$exe'"'
