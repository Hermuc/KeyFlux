@echo off
setlocal
rem Repair the KeyFlux scheduled task (needs admin: RunLevel=Highest).
rem Pure ASCII on purpose -- .cmd is parsed with the OEM codepage.

set "PS1=%~dp0repair-task.ps1"
if not exist "%PS1%" (
    echo [FAIL] missing: %PS1%
    pause
    exit /b 1
)

rem --- admin check: "net session" fails for non-elevated users ---
net session >nul 2>&1
if %errorlevel% neq 0 (
    echo Requesting administrator privileges...
    powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
    exit /b
)

powershell -NoProfile -ExecutionPolicy Bypass -File "%PS1%" -Apply %*
echo.
pause
