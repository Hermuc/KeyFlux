# 把计划任务切到源码树构建的引擎（需要管理员）
#
# 双击运行。会弹 UAC，同意即可。
#
# 用途：开发时验证 `cargo build --release` 的新构建，不必先部署到生产树。
# 生产环境用的是 `D:\PortableApps\KeyFlux-compiled\bin\kf-engine.exe`；
# 本脚本切到 `kf-engine\target\release\kf-engine.exe`，两者是不同文件。
#
# 做了什么：
#   1. 停掉当前引擎 —— 约 1 秒空窗，键盘正常，热键失效
#   2. 计划任务改指向源码树 exe（并补齐命令框/字体/音效依赖）
#   3. 立即启动
#   4. 显示状态
#
# 切回生产树 exe：把计划任务手动改回 `KeyFlux-compiled\bin\kf-engine.exe`。


# 中文输出必须显式声明编码 —— cmd 在中文 Windows 上是 936 (GBK)，
# PowerShell 默认按 GBK 解释自己的 UTF-8 输出，中文全变 mojibake。
# 实测：不加这行时 936 代码页下显示 "��ǰ״̬"，加了才正常。
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

Write-Host ''
Write-Host '即将切换到 Rust 引擎' -ForegroundColor Cyan
Write-Host '  目标：源码树 kf-engine\target\release\kf-engine.exe' -ForegroundColor Yellow
Write-Host ''

& (Join-Path $here 'switch-engine.ps1') -To Rust

Write-Host ''
Write-Host '完成。按任意键关闭。'
$null = $Host.UI.RawUI.ReadKey('NoEcho,IncludeKeyDown')
