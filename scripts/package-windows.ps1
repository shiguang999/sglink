# SPDX-License-Identifier: AGPL-3.0-or-later
#
# 构建 + 打包 Windows 安装包（NSIS .exe）。
#
# 用法（在仓库根目录，PowerShell 7 / pwsh）：
#   pwsh -File scripts/package-windows.ps1
#   pwsh -File scripts/package-windows.ps1 -SkipBuild            # 复用 target\release\sglink-ui.exe
#   pwsh -File scripts/package-windows.ps1 -Version 0.1.0        # 覆盖版本号（默认读根 Cargo.toml）
#   pwsh -File scripts/package-windows.ps1 -PortableOnly         # 不跑 NSIS，只出便携 zip
#
# 产物（dist\windows\ 下）：
#   SgLink-Setup-<version>-windows-x64.exe       NSIS 安装包（per-user，无需管理员）
#   SgLink-<version>-windows-x64-portable.zip    便携版（解压即用）
#   SHA256SUMS.txt
#
# 安装布局（安装目录 = %LOCALAPPDATA%\SgLink，可写 → logs 可写）：
#   sglink-ui.exe
#   logs\README.txt        日志目录（程序把运行日志写在这里；反馈问题时整目录打包）
#   SgLink.ico             快捷方式图标
#   LICENSE / CHANGELOG.md / README-INSTALL.txt
#
# 依赖：Rust 工具链（rust-toolchain.toml）、NSIS 3（makensis；CI 用 choco install nsis）。
# 说明：pwsh 7 必需（脚本输出 UTF-8 文本文件；Windows PowerShell 5.1 读无 BOM UTF-8 会乱码）。
param(
  [string]$Version = "",
  [ValidateSet("x64", "x86")][string]$Arch = "x64",
  [switch]$SkipBuild,
  [switch]$PortableOnly
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Step([string]$Text) { Write-Host ">> $Text" }

function Get-WorkspaceVersion {
  $inPkg = $false
  foreach ($line in Get-Content -LiteralPath (Join-Path $Root "Cargo.toml")) {
    if ($line -match '^\s*\[workspace\.package\]') { $inPkg = $true; continue }
    if ($line -match '^\s*\[') { $inPkg = $false; continue }
    if ($inPkg -and ($line -match '^\s*version\s*=\s*"([^"]+)"')) { return $Matches[1] }
  }
  return $null
}

function Write-Utf8([string]$Path, [string]$Text) {
  $enc = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($Path, $Text, $enc)
}

# 由仓库里现成的 PNG 合成多尺寸 SgLink.ico（PNG 压缩条目，Vista+ 支持；不依赖 PIL 等外部库）。
function New-IcoFromPngs {
  param([string]$OutFile, [int[]]$Sizes, [string]$PngDir)
  $pngs = @()
  foreach ($s in $Sizes) {
    $p = Join-Path $PngDir ("sg-{0}.png" -f $s)
    if (Test-Path -LiteralPath $p) { $pngs += $p }
  }
  if ($pngs.Count -eq 0) { return $false }
  $entries = @()
  $blobs = @()
  foreach ($p in $pngs) {
    $b = [System.IO.File]::ReadAllBytes($p)
    if ($b.Length -lt 24) { continue }
    $w = ([int]$b[16] -shl 24) -bor ([int]$b[17] -shl 16) -bor ([int]$b[18] -shl 8) -bor [int]$b[19]
    $h = ([int]$b[20] -shl 24) -bor ([int]$b[21] -shl 16) -bor ([int]$b[22] -shl 8) -bor [int]$b[23]
    $entries += [pscustomobject]@{ W = $w; H = $h; Len = $b.Length }
    $blobs += , $b
  }
  if ($entries.Count -eq 0) { return $false }
  $offset = 6 + 16 * $entries.Count
  $stream = [System.IO.File]::Create($OutFile)
  $bw = New-Object System.IO.BinaryWriter($stream)
  try {
    $bw.Write([uint16]0)                        # reserved
    $bw.Write([uint16]1)                        # type = icon
    $bw.Write([uint16]$entries.Count)           # count
    for ($i = 0; $i -lt $entries.Count; $i++) {
      $e = $entries[$i]
      $bw.Write([byte]($(if ($e.W -ge 256) { 0 } else { $e.W })))
      $bw.Write([byte]($(if ($e.H -ge 256) { 0 } else { $e.H })))
      $bw.Write([byte]0)                        # color count
      $bw.Write([byte]0)                        # reserved
      $bw.Write([uint16]1)                      # planes
      $bw.Write([uint16]32)                     # bit count
      $bw.Write([uint32]$e.Len)
      $bw.Write([uint32]$offset)
      $offset += $e.Len
    }
    foreach ($b in $blobs) { $bw.Write($b) }
  } finally {
    $bw.Dispose()
    $stream.Dispose()
  }
  return $true
}

function Find-MakeNsis {
  $cmd = Get-Command makensis -ErrorAction SilentlyContinue
  if ($cmd) { return $cmd.Source }
  $candidates = @()
  if (${env:ProgramFiles(x86)}) { $candidates += (Join-Path ${env:ProgramFiles(x86)} "NSIS\makensis.exe") }
  if ($env:ProgramFiles) { $candidates += (Join-Path $env:ProgramFiles "NSIS\makensis.exe") }
  foreach ($c in $candidates) {
    if ($c -and (Test-Path -LiteralPath $c)) { return $c }
  }
  return $null
}

if (-not $Version) { $Version = Get-WorkspaceVersion }
if (-not $Version) { throw "无法从 Cargo.toml 读取版本号（用 -Version 覆盖）" }
$Version = $Version.TrimStart("v")
$Version = $Version -replace '^[vV]', ''

$distDir = Join-Path $Root "dist\windows"
$stageDir = Join-Path $distDir "stage"
$setupExe = Join-Path $distDir ("SgLink-Setup-{0}-windows-{1}.exe" -f $Version, $Arch)
$portableZip = Join-Path $distDir ("SgLink-{0}-windows-{1}-portable.zip" -f $Version, $Arch)
$exe = Join-Path $Root "target\release\sglink-ui.exe"

Step "版本 $Version / 架构 $Arch"

if ($SkipBuild) {
  Step "跳过构建（-SkipBuild）"
} else {
  Step "构建 sglink-ui（release，可能要 5-10 分钟）"
  & cargo build --release -p sglink-ui
  if ($LASTEXITCODE -ne 0) { throw "cargo build 失败（exit $LASTEXITCODE）" }
}
if (-not (Test-Path -LiteralPath $exe)) { throw "缺少 $exe（先 cargo build --release -p sglink-ui）" }

Step "组装 $stageDir"
if (Test-Path -LiteralPath $stageDir) { Remove-Item -LiteralPath $stageDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

Copy-Item -LiteralPath $exe -Destination (Join-Path $stageDir "sglink-ui.exe") -Force

# logs/ 必须在安装目录（per-user 安装 → 一定可写）；程序按「exe 同级 logs」写日志。
$logsDir = Join-Path $stageDir "logs"
New-Item -ItemType Directory -Force -Path $logsDir | Out-Null
Write-Utf8 (Join-Path $logsDir "README.txt") @"
SgLink 日志目录
==============

SgLink 把运行日志写在本目录（与 sglink-ui.exe 同级），
文件名形如 sglink-ui-YYYYMMDD.log（按天追加）。

反馈问题时，请把整个 logs 目录打包（或其中最新的 sglink-ui-*.log）发给支持。

日志不会上传到任何服务器。
"@

foreach ($f in @("LICENSE", "CHANGELOG.md")) {
  $src = Join-Path $Root $f
  if (Test-Path -LiteralPath $src) { Copy-Item -LiteralPath $src -Destination (Join-Path $stageDir $f) -Force }
}

Write-Utf8 (Join-Path $stageDir "README-INSTALL.txt") @"
SgLink $Version（Windows $Arch）

安装：双击 SgLink-Setup-$Version-windows-$Arch.exe，默认安装到 %LOCALAPPDATA%\SgLink（无需管理员）。
启动：开始菜单 > SgLink > SgLink（或桌面快捷方式）。
日志：%LOCALAPPDATA%\SgLink\logs（反馈问题时把整个目录打包）。
卸载：设置 > 应用 > SgLink > 卸载（或安装目录里的 uninstall.exe）。
许可证：AGPL-3.0-or-later，见 LICENSE。

注意：安装包未做 Authenticode 签名，首次运行 Windows SmartScreen 会提示
「Windows 已保护你的电脑」→ 点「更多信息」→「仍要运行」。
"@

# 图标：从 assets\brand\png\sg-*.png 合成多尺寸 ico（失败就跳过，用系统默认图标）。
$icoPath = Join-Path $stageDir "SgLink.ico"
$pngDir = Join-Path $Root "assets\brand\png"
$icoOk = $false
try {
  $icoOk = New-IcoFromPngs -OutFile $icoPath -Sizes @(16, 24, 32, 48, 64, 128, 256) -PngDir $pngDir
} catch {
  Write-Warning "生成 .ico 失败：$($_.Exception.Message)"
}
if ($icoOk) { Step "图标：$icoPath" } else { Step "图标：跳过（未找到 assets\brand\png\sg-*.png）" }

Step "生成便携 zip：$portableZip"
if (Test-Path -LiteralPath $portableZip) { Remove-Item -LiteralPath $portableZip -Force }
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $portableZip -Force

if ($PortableOnly) {
  Step "-PortableOnly：跳过 NSIS 安装包"
} else {
  $makensis = Find-MakeNsis
  if (-not $makensis) {
    throw "找不到 makensis（NSIS 3）。安装：choco install nsis -y，或 winget install NSIS.NSIS；或加 -PortableOnly 只出便携 zip。"
  }
  Step "NSIS：$makensis"
  $nsi = Join-Path $Root "apps\desktop\windows\sglink.nsi"
  if (-not (Test-Path -LiteralPath $nsi)) { throw "缺少 $nsi" }
  # VIProductVersion 需要 4 段数字版本号。
  $parts = @($Version.Split(".") | Select-Object -First 4)
  while ($parts.Count -lt 4) { $parts += "0" }
  $viVersion = ($parts -join ".")
  $nsisArgs = @("-INPUTCHARSET", "UTF8")
  if ($icoOk) { $nsisArgs += "/DICON=$icoPath" }
  $nsisArgs += @(
    "/DVERSION=$Version",
    "/DVI_VERSION=$viVersion",
    "/DSTAGE=$stageDir",
    "/DOUTFILE=$setupExe",
    $nsi
  )
  if (Test-Path -LiteralPath $setupExe) { Remove-Item -LiteralPath $setupExe -Force }
  & $makensis @nsisArgs
  if ($LASTEXITCODE -ne 0) { throw "makensis 失败（exit $LASTEXITCODE）" }
  if (-not (Test-Path -LiteralPath $setupExe)) { throw "makensis 没有产出 $setupExe" }
}

Step "校验产物"
$outputs = @($portableZip)
if (-not $PortableOnly) { $outputs = @($setupExe) + $outputs }
$sums = @()
foreach ($f in $outputs) {
  if (-not (Test-Path -LiteralPath $f)) { throw "缺少产物 $f" }
  $hash = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLower()
  $size = (Get-Item -LiteralPath $f).Length
  $sums += ("{0}  {1}" -f $hash, (Split-Path -Leaf $f))
  Write-Host ("   {0}  {1:N1} MiB" -f (Split-Path -Leaf $f), ($size / 1MB))
}
Write-Utf8 (Join-Path $distDir "SHA256SUMS.txt") (($sums -join "`n") + "`n")
Step "完成"
