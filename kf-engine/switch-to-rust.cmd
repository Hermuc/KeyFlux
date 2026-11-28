@echo off
REM Switch KeyFlux to the Rust engine (needs admin)
REM Double-click to run. Elevates itself via PowerShell Start-Process -Verb RunAs.

setlocal
set "PS1=%~dp0switch-to-rust.ps1"

powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Process -FilePath powershell -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','%PS1%' -Verb RunAs"

exit /b 0
