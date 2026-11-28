# 回滚到 AHK 引擎（需要管理员）
#
# 双击运行。会弹 UAC，同意即可。

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

Write-Host ''
Write-Host '即将回滚到 AHK 引擎' -ForegroundColor Cyan
Write-Host ''

& (Join-Path $here 'switch-engine.ps1') -To Ahk

Write-Host ''
Write-Host '完成。按任意键关闭。'
$null = $Host.UI.RawUI.ReadKey('NoEcho,IncludeKeyDown')
