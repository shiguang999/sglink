# SPDX-License-Identifier: AGPL-3.0-or-later
# SgLink Android APK 构建（Windows PowerShell 版，对应 scripts/build-android-apk.sh）
#
# 依赖：Android SDK（build-tools 34 / platform android-34）、NDK 26.x、JDK 17+、
#       Rust（rustup target add aarch64-linux-android x86_64-linux-android）
# 用法：powershell -ExecutionPolicy Bypass -File scripts\build-android-apk.ps1
param(
  [string]$OutDir = "dist\mobile"
)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

$Sdk = $env:ANDROID_HOME; if (-not $Sdk) { $Sdk = $env:ANDROID_SDK_ROOT }
if (-not $Sdk) { $Sdk = "$env:LOCALAPPDATA\Android\Sdk" }
$Ndk = Get-ChildItem "$Sdk\ndk" -Directory | Sort-Object Name | Select-Object -Last 1
if (-not $Ndk) { throw "未找到 NDK（$Sdk\ndk）" }
$Nd = $Ndk.FullName
$Tc = "$Nd\toolchains\llvm\prebuilt\windows-x86_64\bin"
$Bt = "$Sdk\build-tools\34.0.0"
$Res = "$Sdk\platforms\android-34\android.jar"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

function Build-Abi([string]$triple, [string]$abi, [string]$clang) {
  $upper = $triple.ToUpper().Replace('-', '_')
  Write-Host ">> rust ffi $triple"
  $env:CARGO_TARGET_DIR = "$env:TEMP\sglink-android-target"
  Set-Item -Path "Env:CC_$upper" -Value "$Tc\$clang.exe"
  Set-Item -Path "Env:CXX_$upper" -Value "$Tc\$clang++.exe"
  Set-Item -Path "Env:AR_$upper" -Value "$Tc\llvm-ar.exe"
  Set-Item -Path "Env:CARGO_TARGET_${upper}_LINKER" -Value "$Tc\$clang.exe"
  # cc-rs 需要 <triple>-clang：在临时目录建同名 exe 复制（Windows 无 symlink 依赖）
  $fake = "$env:TEMP\sglink-fakebin-$abi"; New-Item -ItemType Directory -Force -Path $fake | Out-Null
  Copy-Item "$Tc\$clang.exe" "$fake\$triple-clang.exe" -Force
  Copy-Item "$Tc\$clang++.exe" "$fake\$triple-clang++.exe" -Force
  Copy-Item "$Tc\llvm-ar.exe" "$fake\$triple-ar.exe" -Force
  Copy-Item "$Tc\llvm-ranlib.exe" "$fake\$triple-ranlib.exe" -Force -ErrorAction SilentlyContinue
  $env:PATH = "$fake;$env:PATH"
  cargo build --release -p sglink-ffi --target $triple
  Write-Host ">> jni $abi"
  New-Item -ItemType Directory -Force -Path "stage\lib\$abi" | Out-Null
  & "$Tc\$clang++.exe" -shared -fPIC -std=c++17 -O2 `
    -I "crates\platform\sglink-ffi\include" -I "bindings\android\jni" `
    -o "stage\lib\$abi\libsglink_jni.so" `
    "bindings\android\jni\sglink_jni.cpp" `
    "$env:CARGO_TARGET_DIR\$triple\release\libsglink_ffi.a" -llog -landroid -lc++_shared
  Copy-Item "$Nd\toolchains\llvm\prebuilt\windows-x86_64\sysroot\usr\lib\$triple\libc++_shared.so" "stage\lib\$abi\"
}

Remove-Item -Recurse -Force stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path stage\classes | Out-Null
Build-Abi "aarch64-linux-android" "arm64-v8a" "aarch64-linux-android24-clang"
Build-Abi "x86_64-linux-android" "x86_64" "x86_64-linux-android24-clang"

Write-Host ">> java + dex + package"
$javaFiles = Get-ChildItem apps\android-shell\src -Recurse -Filter *.java | ForEach-Object { $_.FullName }
& javac -source 8 -target 8 -classpath $Res -d stage\classes @javaFiles
$classFiles = Get-ChildItem stage\classes -Recurse -Filter *.class | ForEach-Object { $_.FullName }
& "$Bt\d8.bat" --lib $Res --min-api 24 --output stage --release @classFiles
& "$Bt\aapt2.exe" link -o stage\base.apk -I $Res --manifest apps\android-shell\AndroidManifest.xml `
  --min-sdk-version 24 --target-sdk-version 34
Push-Location stage
try {
  Expand-Archive -Path base.apk -DestinationPath . -Force
  Remove-Item base.apk
  Remove-Item raw.apk -ErrorAction SilentlyContinue
  Compress-Archive -Path resources.arsc -DestinationPath raw.zip -Force
  Compress-Archive -Path AndroidManifest.xml, classes.dex, lib -DestinationPath raw2.zip -Force
  # zip 合并（PowerShell 无原生 zip 追加，用 .NET）
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $out = Join-Path $PWD "raw.apk"
  Copy-Item raw.zip $out -Force
  [System.IO.Compression.ZipFile]::OpenRead((Resolve-Path raw2.zip)).Entries | ForEach-Object {
    [System.IO.Compression.ZipFile]::Open($out, 'Update').Dispose()
  }
  # 简化：直接用 jar 打包（JDK 自带）
  Remove-Item $out -ErrorAction SilentlyContinue
  & jar cMf raw.apk resources.arsc
  & jar uf raw.apk AndroidManifest.xml
  & jar uf raw.apk classes.dex
  & jar uf raw.apk lib
  & "$Bt\zipalign.exe" -f -p 4 raw.apk aligned.apk
  $ks = "$env:USERPROFILE\.android\debug.keystore"
  if (-not (Test-Path $ks)) {
    & keytool -genkeypair -keystore $ks -storepass android -keypass android -alias androiddebugkey `
      -dname "CN=Android Debug,O=Android,C=US" -keyalg RSA -keysize 2048 -validity 10000
  }
  & "$Bt\apksigner.bat" sign --ks $ks --ks-pass pass:android --key-pass pass:android `
    --ks-key-alias androiddebugkey --out "..\$OutDir\sglink-android-arm64.apk" aligned.apk
} finally { Pop-Location }

Write-Host ">> APK: $Root\$OutDir\sglink-android-arm64.apk"
