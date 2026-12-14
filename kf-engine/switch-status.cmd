@echo off
REM Show which engine is running (no admin)
REM Double-click to run. No elevation needed.

setlocal
set "PS1=%~dp0switch-status.ps1"

powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%"

exit /b 0
