@echo off
REM ============================================================
REM  KeyFlux engine switch (self-elevating)
REM
REM  Double-click -> UAC -> stop AHK engine -> repoint scheduled
REM  task to the Rust engine -> start it.
REM
REM  Why elevation is required:
REM    1. Set-ScheduledTask needs admin.
REM    2. The command box runs at RunLevel=Highest. A normal process
REM       posting to it is blocked by UIPI (ERROR_ACCESS_DENIED 5),
REM       which fails silently. Engine and command box must match.
REM
REM  Rollback: run switch-to-ahk.cmd in the same folder.
REM ============================================================

setlocal
cd /d "%~dp0"

echo.
echo Requesting administrator rights...
echo.

net session >nul 2>&1
if %errorlevel% neq 0 (
  powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
  exit /b
)

echo ============================================================
echo  KeyFlux: AHK -^> Rust
echo ============================================================
echo.

powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0switch-engine.ps1" -To Rust

echo.
echo ============================================================
echo  Done. Press any key to close.
echo  If hotkeys misbehave, run switch-to-ahk.cmd to roll back.
echo ============================================================
pause >nul
