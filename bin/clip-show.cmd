@echo off
REM 剪贴板历史选择器 —— 供用户绑定热键调用。
REM
REM 用法：把本文件绑到一个热键（KeyFlux 的「运行程序」动作、或系统快捷键、或 AHK）。
REM 它会弹出最近 10 条剪贴板历史，点一条即粘贴到当前窗口。
REM
REM 为什么用 start：选择器是 GUI 进程，start 让 .cmd 立即返回，
REM 不占住调用方（热键工具通常等待子进程退出）。

set "HERE=%~dp0"
start "" "%HERE%kf-engine.exe" --config "%HERE%..\data\config.json" --clip-show
