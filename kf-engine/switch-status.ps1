# 查看当前是哪个引擎在跑（不需要管理员）

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
& (Join-Path $here 'switch-engine.ps1') -To Status
Write-Host ''
Write-Host '按任意键关闭。'
$null = $Host.UI.RawUI.ReadKey('NoEcho,IncludeKeyDown')
