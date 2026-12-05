@echo off
rem Build script wrapper for the LAN remote assistance tool.
rem Edit build.ps1 to change version or options.
setlocal
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0build.ps1" %*
set ERR=%ERRORLEVEL%
if not "%ERR%"=="0" (
    echo.
    echo Build failed with exit code %ERR%.
    pause
)
exit /b %ERR%
