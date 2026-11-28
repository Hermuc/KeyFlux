# 切到 Rust 引擎（需要管理员）
#
# 双击运行。会弹 UAC，同意即可。
#
# 做了什么：
#   1. 停掉 KeyFlux（AHK 版）—— 约 1 秒空窗，键盘正常，热键失效
#   2. 计划任务改指向 Rust 引擎
#   3. 立即启动 Rust 引擎
#   4. 显示状态
#
# 出问题就双击 switch-to-ahk.cmd 回滚。

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

Write-Host ''
Write-Host '即将切换到 Rust 引擎' -ForegroundColor Cyan
Write-Host '  回滚：双击 switch-to-ahk.cmd' -ForegroundColor Yellow
Write-Host ''

& (Join-Path $here 'switch-engine.ps1') -To Rust

Write-Host ''
Write-Host '完成。按任意键关闭。'
$null = $Host.UI.RawUI.ReadKey('NoEcho,IncludeKeyDown')
