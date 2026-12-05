#Requires -Version 5.1
<#
    墨雪飘影远程工具 - Windows 打包脚本

    用法：
        powershell -ExecutionPolicy Bypass -File build.ps1
        powershell -ExecutionPolicy Bypass -File build.ps1 -Version 1.0.1
        powershell -ExecutionPolicy Bypass -File build.ps1 -AllowNewGo   # 允许用 Go 1.21+ 编译（不支持 Win7）

    输出（2 种形态 × 64/32 位，共 4 个 exe；公网服务器见 mxpy_rd_server 仓库）：
        dist\mxpy_rd_modern_x64_v<版本>.exe        现代界面，完整版
        dist\mxpy_rd_modern_x86_v<版本>.exe
        dist\mxpy_rd_host_modern_x64_v<版本>.exe   现代界面，仅被控端
        dist\mxpy_rd_host_modern_x86_v<版本>.exe
        mxpy_rd_v<版本>.zip                含上述程序和说明文档
#>
[CmdletBinding()]
param(
    [string]$Version = "1.12.2",
    [switch]$Console,
    [switch]$AllowNewGo,
    [switch]$SkipTests,
    [switch]$NoZip
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

function Fail([string]$message) {
    Write-Host ""
    Write-Host "错误：$message" -ForegroundColor Red
    exit 1
}

Write-Host "==> 检查 Go 工具链" -ForegroundColor Cyan
$go = Get-Command go -ErrorAction SilentlyContinue
if (-not $go) {
    Fail "未找到 go 命令。请安装 Go 1.20.14（Windows 7 / Server 2012 支持的最后版本）并加入 PATH。"
}

$goVersion = (& go version) 2>&1
if ($goVersion -notmatch 'go(\d+)\.(\d+)') {
    Fail "无法识别 Go 版本：$goVersion"
}
$goMajor = [int]$Matches[1]
$goMinor = [int]$Matches[2]
Write-Host "    $goVersion"

if (($goMajor -gt 1 -or ($goMajor -eq 1 -and $goMinor -gt 20)) -and -not $AllowNewGo) {
    Write-Host ""
    Write-Host "检测到 Go $goMajor.$goMinor，但 Go 1.21 起已不再支持 Windows 7 / Windows Server 2012。" -ForegroundColor Yellow
    Write-Host "用当前版本编译出的 exe 在这两个系统上会无法启动。" -ForegroundColor Yellow
    Write-Host ""
    Write-Host "请安装 Go 1.20.14 后再编译：" -ForegroundColor Yellow
    Write-Host "    go install golang.org/dl/go1.20.14@latest" -ForegroundColor Yellow
    Write-Host "    go1.20.14 download" -ForegroundColor Yellow
    Write-Host "    `$env:PATH = `"`$env:USERPROFILE\go\bin;`$env:PATH`"" -ForegroundColor Yellow
    Write-Host ""
    Write-Host "如果只打算在 Windows 10/11 上运行，可加 -AllowNewGo 参数跳过此检查。" -ForegroundColor Yellow
    Fail "Go 版本不满足 Windows 7 兼容性要求。"
}

if (-not (Test-Path (Join-Path $root "go.mod"))) {
    Fail "请在项目根目录运行本脚本（找不到 go.mod）。"
}

if (-not (Test-Path (Join-Path $root "rsrc_windows_amd64.syso")) -or
    -not (Test-Path (Join-Path $root "rsrc_windows_386.syso"))) {
    Write-Host "警告：缺少 rsrc_windows_*.syso，编译出的程序将没有图标和现代控件样式。" -ForegroundColor Yellow
    Write-Host "      可执行 go install github.com/akavel/rsrc@latest 后重新生成，详见 README。" -ForegroundColor Yellow
}

if (-not $SkipTests) {
    Write-Host "==> 运行协议与公网传输层单元测试" -ForegroundColor Cyan
    $ErrorActionPreference = "Continue"
    & go test ./internal/session ./internal/transport -count=1
    $testExit = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    if ($testExit -ne 0) {
        Fail "单元测试未通过，已中止打包。"
    }
}

# 自动探测 mingw-w64 交叉编译器：两套架构都齐全才启用 cgo。
# 启用 cgo 时会编译进 DXGI 桌面复制采集（Windows 8+ 生效，Windows 7 自动退回 GDI）；
# 没有编译器则只编译纯 GDI 版本，功能完全一致，只是少了 DXGI 加速。
$ccX64 = $null
$ccX86 = $null
foreach ($c in @("x86_64-w64-mingw32-gcc")) {
    $cmd = Get-Command $c -ErrorAction SilentlyContinue
    if ($cmd) { $ccX64 = $cmd.Source; break }
}
foreach ($c in @("i686-w64-mingw32-gcc")) {
    $cmd = Get-Command $c -ErrorAction SilentlyContinue
    if ($cmd) { $ccX86 = $cmd.Source; break }
}

$useCgo = ($null -ne $ccX64 -and $null -ne $ccX86)
if ($useCgo) {
    Write-Host "==> 检测到 mingw-w64：启用 cgo，DXGI 桌面复制采集可用（Windows 8+）" -ForegroundColor Cyan
    $env:CGO_ENABLED = "1"
} else {
    Write-Host "==> 未检测到 mingw-w64：编译纯 GDI 版本（Windows 8+ 无 DXGI 加速，功能不受影响）" -ForegroundColor Yellow
    Write-Host "    需要 DXGI 时请安装 mingw-w64 并确保以下命令在 PATH 中：" -ForegroundColor Yellow
    Write-Host "      x86_64-w64-mingw32-gcc / i686-w64-mingw32-gcc" -ForegroundColor Yellow
    $env:CGO_ENABLED = "0"
}
$env:GOOS = "windows"

$ldflags = "-s -w -X main.version=$Version"
if (-not $Console) {
    $ldflags += " -H windowsgui"
}

$targets = @(
    @{ Arch = "amd64"; Suffix = "x64"; Desc = "64 位" },
    @{ Arch = "386";   Suffix = "x86"; Desc = "32 位" }
)

$variants = @(
    @{ Name = "modern";       Tags = "modern";         Desc = "现代界面（完整版）" },
    @{ Name = "host_modern";  Tags = "modern,hostonly";Desc = "现代界面（仅被控端）" }
)

$dist = Join-Path $root "dist"
if (Test-Path $dist) {
    Remove-Item $dist -Recurse -Force
}
New-Item -ItemType Directory -Path $dist | Out-Null

foreach ($variant in $variants) {
    foreach ($target in $targets) {
        $env:GOARCH = $target.Arch
        if ($useCgo) {
            if ($target.Arch -eq "amd64") { $env:CC = $ccX64 } else { $env:CC = $ccX86 }
        }
        $exeName = "mxpy_rd_$($variant.Name)_$($target.Suffix)_v$Version.exe"
        Write-Host "==> 编译 $exeName（windows/$($target.Arch)，$($variant.Desc)）" -ForegroundColor Cyan
        $buildArgs = @("build", "-trimpath", "-buildvcs=false")
        if ($variant.Tags -ne "") {
            $buildArgs += @("-tags", $variant.Tags)
        }
        $buildArgs += @("-ldflags", $ldflags, "-o", (Join-Path $dist $exeName), ".")
        $ErrorActionPreference = "Continue"
        & go @buildArgs
        $buildExit = $LASTEXITCODE
        $ErrorActionPreference = "Stop"
        if ($buildExit -ne 0) {
            Fail "编译 $exeName 失败。"
        }
    }
}

foreach ($doc in @("README.md", "PUBLIC_NETWORK.md", "使用说明.txt")) {
    $path = Join-Path $root $doc
    if (Test-Path $path) {
        Copy-Item $path $dist -Force
    }
}

Write-Host ""
Write-Host "==> 编译完成" -ForegroundColor Green
Get-ChildItem $dist | ForEach-Object {
    Write-Host ("    {0,-34} {1,12:N0} 字节" -f $_.Name, $_.Length)
}

if (-not $NoZip) {
    $zip = Join-Path $root "mxpy_rd_v$Version.zip"
    if (Test-Path $zip) {
        Remove-Item $zip -Force
    }
    Compress-Archive -Path (Join-Path $dist "*") -DestinationPath $zip -CompressionLevel Optimal
    Write-Host "==> 打包完成：$zip" -ForegroundColor Green
}

Write-Host ""
Write-Host "提示：" -ForegroundColor Cyan
Write-Host "  1. 首次运行被控端时，如出现 Windows 防火墙提示，请选择“允许访问”。"
Write-Host "  2. 也可手动放行端口（管理员命令行）："
Write-Host '     netsh advfirewall firewall add rule name="LAN远程协助" dir=in action=allow protocol=TCP localport=9527'
Write-Host "  3. 公网模式不需要在被控端开放端口；中转服务器需开放 TCP+UDP 9528，部署见 PUBLIC_NETWORK.md。"
