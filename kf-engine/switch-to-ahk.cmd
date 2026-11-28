@echo off
REM Roll back to the AHK engine (self-elevating).
REM See switch-to-rust.cmd for why elevation is required.
setlocal
cd /d "%~dp0"

net session >nul 2>&1
if %errorlevel% neq 0 (
  powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
  exit /b
)

echo ============================================================
echo  KeyFlux: Rust -^> AHK (rollback)
echo ============================================================
echo.

powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0switch-engine.ps1" -To Ahk

echo.
echo Done. Press any key to close.
pause >nul
