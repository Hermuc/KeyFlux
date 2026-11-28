# 查看当前是哪个引擎在跑（不需要管理员）


# 中文输出必须显式声明编码 —— cmd 在中文 Windows 上是 936 (GBK)，
# PowerShell 默认按 GBK 解释自己的 UTF-8 输出，中文全变 mojibake。
# 实测：不加这行时 936 代码页下显示 "��ǰ״̬"，加了才正常。
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
& (Join-Path $here 'switch-engine.ps1') -To Status
Write-Host ''
Write-Host '按任意键关闭。'
$null = $Host.UI.RawUI.ReadKey('NoEcho,IncludeKeyDown')
