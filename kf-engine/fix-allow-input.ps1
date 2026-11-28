# 修复计划任务：补上 KF_ALLOW_INPUT=1 和 KF_EXEC_DRY=0（需要管理员）
#
# 双击运行，弹 UAC 点「是」。
#
# 为什么必须修：
#   Rust 引擎默认 allow_input=false + dry_run=true（开发期防误注入），
#   AHK 版没有这个开关。漏掉它的后果不是「某个键不灵」，
#   而是所有动作都不执行 —— 热键、缩写命令、插件动作全部失效。

[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'

$exe = 'D:\Repos\KeyFlux-source\kf-engine\target\release\kf-engine.exe'
$cfg = 'D:\PortableApps\KeyFlux-compiled\data\config.json'
$log = 'D:\PortableApps\KeyFlux-compiled\logs\kf-engine.log'

Write-Host ''
Write-Host '修复计划任务的环境变量' -ForegroundColor Cyan
Write-Host ''

if (-not (Test-Path $exe)) {
    Write-Host "✗ 找不到引擎: $exe" -ForegroundColor Red
    Read-Host '按回车关闭'
    exit 1
}

$inner = 'if exist "{0}" set "KF_ALLOW_INPUT=1" && set "KF_EXEC_DRY=0" && start "" "{0}" --config "{1}" --log "{2}" --intercept' -f $exe, $cfg, $log

try {
    $action = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument ("/c $inner") `
        -WorkingDirectory 'D:\PortableApps\KeyFlux-compiled'
    Set-ScheduledTask -TaskName 'KeyFlux' -Action $action | Out-Null
} catch {
    Write-Host "✗ 写入失败: $_" -ForegroundColor Red
    Write-Host '   （需要管理员权限）' -ForegroundColor Yellow
    Read-Host '按回车关闭'
    exit 1
}

Write-Host '✓ 已写入' -ForegroundColor Green
Write-Host ''
Write-Host '当前计划任务命令：' -ForegroundColor Cyan
$t = (schtasks /Query /TN KeyFlux /XML 2>&1 | Out-String)
if ($t -match '<Arguments>(.*?)</Arguments>') {
    Write-Host ('  ' + $Matches[1])
}

Write-Host ''
Write-Host '现在重启引擎让改动生效...' -ForegroundColor Cyan
Get-Process -Name 'kf-engine','KeyFlux-CommandInput' -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 1000
Start-ScheduledTask -TaskName 'KeyFlux'
Start-Sleep -Milliseconds 4000

$p = Get-Process -Name 'kf-engine' -ErrorAction SilentlyContinue
if ($p) {
    Write-Host "✓ 引擎已启动 PID=$($p.Id)" -ForegroundColor Green
} else {
    Write-Host '✗ 引擎未启动，请检查日志' -ForegroundColor Red
}

Write-Host ''
Write-Host '完成。现在试试按 f 键。' -ForegroundColor Green
Write-Host ''
Read-Host '按回车关闭'
