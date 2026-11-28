# 回滚到 AHK 引擎（需要管理员）
#
# 双击运行。会弹 UAC，同意即可。


# 中文输出必须显式声明编码 —— cmd 在中文 Windows 上是 936 (GBK)，
# PowerShell 默认按 GBK 解释自己的 UTF-8 输出，中文全变 mojibake。
# 实测：不加这行时 936 代码页下显示 "��ǰ״̬"，加了才正常。
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

Write-Host ''
Write-Host '即将回滚到 AHK 引擎' -ForegroundColor Cyan
Write-Host ''

& (Join-Path $here 'switch-engine.ps1') -To Ahk

Write-Host ''
Write-Host '完成。按任意键关闭。'
$null = $Host.UI.RawUI.ReadKey('NoEcho,IncludeKeyDown')
