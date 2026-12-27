; SPDX-License-Identifier: AGPL-3.0-or-later
;
; SgLink Windows 安装包（NSIS 3.x，Unicode，per-user 安装 → 不需要管理员 → 安装目录可写）。
;
; 由 scripts/package-windows.ps1 调用（不要直接双击编译）：
;   makensis -INPUTCHARSET UTF8 ^
;     /DVERSION=0.1.0 /DVI_VERSION=0.1.0.0 ^
;     /DSTAGE=<stage 目录> /DOUTFILE=<输出 exe> [/DICON=<.ico>] ^
;     apps\desktop\windows\sglink.nsi
;
; stage 目录由打包脚本组装好：sglink-ui.exe、logs\README.txt、SgLink.ico、
; LICENSE、CHANGELOG.md、README-INSTALL.txt —— 这里只负责安装/卸载/快捷方式/注册表。
;
; 设计要点：
;   - 安装目录 %LOCALAPPDATA%\SgLink（per-user）：程序按「exe 同级 logs」写日志，
;     放在用户目录下一定可写（Program Files 需要管理员且默认只读）。
;   - 安装时显式创建 logs\ 目录，卸载时保留用户日志（先提示，见 un.onInit）。
;   - 卸载项写 HKCU（per-user 安装不碰 HKLM）。

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef VI_VERSION
  !define VI_VERSION "0.1.0.0"
!endif
!ifndef STAGE
  !error "需要 /DSTAGE=<stage 目录>（由 scripts/package-windows.ps1 组装）"
!endif
!ifndef OUTFILE
  !define OUTFILE "SgLink-Setup-${VERSION}-windows-x64.exe"
!endif

Unicode true
SetCompressor /SOLID lzma
SetCompressorDictSize 32

!define PRODUCT_NAME "SgLink"
!define PRODUCT_EXE "sglink-ui.exe"
!define PRODUCT_PUBLISHER "The SgLink contributors"
!define PRODUCT_WEB_SITE "https://gitee.com/weixy0719/sglink"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\SgLink"
!define APP_KEY "Software\SgLink"

Name "${PRODUCT_NAME}"
BrandingText "${PRODUCT_NAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\SgLink"
InstallDirRegKey HKCU "${APP_KEY}" "InstallDir"
; per-user 安装：不需要 UAC 提权，装到用户目录，logs 可写。
RequestExecutionLevel user
ShowInstDetails show
ShowUninstDetails show

VIProductVersion "${VI_VERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileDescription" "${PRODUCT_NAME} 安装程序"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "AGPL-3.0-or-later"
VIAddVersionKey /LANG=1033 "CompanyName" "${PRODUCT_PUBLISHER}"

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!define MUI_ABORTWARNING
; 安装包与卸载器图标（.ico 由打包脚本从 assets/brand/png 合成；没有就跳过）
!ifdef ICON
  !define MUI_ICON "${ICON}"
  !define MUI_UNICON "${ICON}"
  Icon "${ICON}"
  UninstallIcon "${ICON}"
!endif

!define MUI_FINISHPAGE_RUN "$INSTDIR\${PRODUCT_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "立即启动 ${PRODUCT_NAME}"
!define MUI_FINISHPAGE_SHOWREADME "$INSTDIR\README-INSTALL.txt"
!define MUI_FINISHPAGE_SHOWREADME_TEXT "查看安装说明（含日志位置）"
!define MUI_FINISHPAGE_SHOWREADME_NOTCHECKED

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

; ---------------------------------------------------------------------------
; 安装
; ---------------------------------------------------------------------------
Section "${PRODUCT_NAME} 主程序（必需）" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  File /r "${STAGE}\*.*"

  ; 日志目录（程序写日志的位置；显式创建，保证权限与 README 存在）
  CreateDirectory "$INSTDIR\logs"
  ${IfNot} ${FileExists} "$INSTDIR\logs\README.txt"
    FileOpen $0 "$INSTDIR\logs\README.txt" w
    FileWrite $0 "SgLink 日志目录$\r$\n$\r$\n程序把运行日志写在这里。反馈问题时请把整个 logs 目录打包发给支持。$\r$\n"
    FileClose $0
  ${EndIf}

  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; 开始菜单
  CreateDirectory "$SMPROGRAMS\${PRODUCT_NAME}"
  CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}\${PRODUCT_NAME}.lnk" "$INSTDIR\${PRODUCT_EXE}" "" "$INSTDIR\SgLink.ico" 0
  CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}\日志目录.lnk" "$INSTDIR\logs"
  CreateShortCut "$SMPROGRAMS\${PRODUCT_NAME}\卸载 ${PRODUCT_NAME}.lnk" "$INSTDIR\uninstall.exe"

  ; 注册表：安装位置 + 卸载项（HKCU，per-user）
  WriteRegStr HKCU "${APP_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${APP_KEY}" "Version" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${PRODUCT_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "${PRODUCT_WEB_SITE}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${PRODUCT_EXE}"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "桌面快捷方式（可选）" SecDesktop
  CreateShortCut "$DESKTOP\${PRODUCT_NAME}.lnk" "$INSTDIR\${PRODUCT_EXE}" "" "$INSTDIR\SgLink.ico" 0
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "SgLink 主程序、开始菜单项与卸载项（安装到 %LOCALAPPDATA%\SgLink）。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "在桌面创建 SgLink 快捷方式。"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ---------------------------------------------------------------------------
; 卸载
; ---------------------------------------------------------------------------
Function un.onInit
  ; 卸载会删掉安装目录（含 logs）。提示用户先备份日志。
  MessageBox MB_YESNO|MB_ICONQUESTION \
    "卸载将删除 ${PRODUCT_NAME} 安装目录（$INSTDIR），包括其中的 logs 日志目录。$\r$\n$\r$\n如需反馈问题，请先把 logs 目录复制到别处。$\r$\n$\r$\n继续卸载？" \
    IDYES un_go IDNO un_abort
  un_abort:
  Abort
  un_go:
FunctionEnd

Function un.onUninstSuccess
  HideWindow
  MessageBox MB_ICONINFORMATION|MB_OK "${PRODUCT_NAME} 已卸载。"
FunctionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\${PRODUCT_NAME}\${PRODUCT_NAME}.lnk"
  Delete "$SMPROGRAMS\${PRODUCT_NAME}\日志目录.lnk"
  Delete "$SMPROGRAMS\${PRODUCT_NAME}\卸载 ${PRODUCT_NAME}.lnk"
  RMDir "$SMPROGRAMS\${PRODUCT_NAME}"
  Delete "$DESKTOP\${PRODUCT_NAME}.lnk"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "${APP_KEY}"

  ; 先删快捷方式 / 注册表 / 卸载器，再清安装目录（含 logs）
  Delete "$INSTDIR\uninstall.exe"
  RMDir /r "$INSTDIR"
SectionEnd
