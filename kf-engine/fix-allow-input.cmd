@echo off
REM Fix the scheduled task so injected input is actually allowed (needs admin).
setlocal
set "PS1=%~dp0fix-allow-input.ps1"
powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Process -FilePath powershell -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','%PS1%' -Verb RunAs"
exit /b 0
