<#
.SYNOPSIS
诊断并修复 KeyFlux 计划任务的引擎参数。

.DESCRIPTION
确保计划任务的 kf-engine.exe 带上 --allow-input 与 --exec。

缺 --allow-input => WinExecutor 拒绝注入；
缺 --exec       => dry_run = true，动作只打印不执行。
两条任缺一条，症状都是「所有热键静默失效」——
引擎照常运行、日志照常打印「执行 [...] 完成」，但一个键都没真正发出去。

参数来源：kf-engine/src/winexec.rs 的 from_env()
  allow = has_flag("--allow-input") || env KF_ALLOW_INPUT == "1"
  dry   = if has_flag("--exec") { false } else { env KF_EXEC_DRY != "0" }
命令行优先于环境变量。本脚本用命令行方式 —— 写进计划任务属性，
Get-ScheduledTask 一眼能看见，不必再猜环境变量。

.PARAMETER Apply
真正写入。不加则只诊断（不需要管理员）。

.PARAMETER ProdDir
生产树根目录。默认 D:\PortableApps\KeyFlux-compiled。

.EXAMPLE
pwsh -File tools/repair-task.ps1
  只诊断，列出问题，不改任何东西。

.EXAMPLE
pwsh -File tools/repair-task.ps1 -Apply
  修复（需要管理员）。会先把任务 XML 备份到 %TEMP%。
#>
[CmdletBinding()]
param(
    [switch]$Apply,
    [string]$TaskName = "KeyFlux",
    [string]$ProdDir  = "D:\PortableApps\KeyFlux-compiled"
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$exe = Join-Path $ProdDir "bin\kf-engine.exe"
$cfg = Join-Path $ProdDir "data\config.json"
$log = Join-Path $ProdDir "logs\kf-engine.log"

# --- 读当前任务 -------------------------------------------------
$task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
if (-not $task) {
    Write-Host "X 任务不存在: $TaskName" -ForegroundColor Red
    exit 1
}
if ($task.Actions.Count -gt 1) {
    Write-Host "WARN 该任务有 $($task.Actions.Count) 个 Action，本脚本只处理第一个" -ForegroundColor Yellow
}
$action = $task.Actions | Select-Object -First 1
$argv = @()
if ($action.Arguments) { $argv = $action.Arguments -split "\s+" }

# --- 诊断 -------------------------------------------------------
$problems = @()
if ($action.Execute -ne $exe) {
    $problems += "Command 指向 $($action.Execute)，应为 $exe"
}
if ($argv -notcontains "--allow-input") {
    $problems += "缺 --allow-input —— 输入注入被拒绝，所有热键静默失效"
}
if ($argv -notcontains "--exec") {
    $problems += "缺 --exec —— dry_run=true，动作只打印不执行"
}
if ($argv -notcontains "--intercept") {
    $problems += "缺 --intercept —— 按键会漏到前台程序"
}
if ($action.WorkingDirectory -ne $ProdDir) {
    $problems += "WorkingDirectory 是 $($action.WorkingDirectory)，应为 $ProdDir"
}
if (-not (Test-Path $exe)) { $problems += "引擎不存在: $exe" }
if (-not (Test-Path $cfg)) { $problems += "配置不存在: $cfg" }

Write-Host ""
Write-Host "当前计划任务 ($TaskName):" -ForegroundColor Cyan
Write-Host "  Command:          $($action.Execute)"
Write-Host "  Arguments:        $($action.Arguments)"
Write-Host "  WorkingDirectory: $($action.WorkingDirectory)"
Write-Host ""

if ($problems.Count -eq 0) {
    Write-Host "OK 配置正确，无需修复" -ForegroundColor Green
    exit 0
}

Write-Host "发现 $($problems.Count) 个问题:" -ForegroundColor Yellow
$problems | ForEach-Object { Write-Host "  * $_" -ForegroundColor Yellow }
Write-Host ""

if (-not $Apply) {
    Write-Host "只诊断，未修改。加 -Apply 修复（需要管理员）。" -ForegroundColor Cyan
    exit 2
}

# --- 提权检查 ---------------------------------------------------
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) {
    Write-Host "X 需要管理员权限 —— RunLevel=Highest 的任务，非提权 Set-ScheduledTask 会「拒绝访问」" -ForegroundColor Red
    Write-Host "  用 tools\repair-task.cmd（自带 UAC 提权），或右键 PowerShell 选「以管理员身份运行」。" -ForegroundColor Red
    exit 3
}

# --- 备份 -------------------------------------------------------
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$bak = Join-Path $env:TEMP "kf-task-$stamp.xml"
schtasks /Query /TN $TaskName /XML | Out-File $bak -Encoding utf8
Write-Host "已备份当前任务定义: $bak" -ForegroundColor Cyan

# --- 写入 -------------------------------------------------------
$newArgs = "--config `"$cfg`" --log `"$log`" --intercept --allow-input --exec"
try {
    $newAction = New-ScheduledTaskAction -Execute $exe -Argument $newArgs -WorkingDirectory $ProdDir
    Set-ScheduledTask -TaskName $TaskName -Action $newAction | Out-Null
    Write-Host "OK 已写入" -ForegroundColor Green
} catch {
    Write-Host "X 写入失败: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host "  回滚命令（管理员）:" -ForegroundColor Yellow
    Write-Host "    schtasks /Create /TN $TaskName /XML $bak /F" -ForegroundColor Yellow
    exit 4
}

# --- 验证 -------------------------------------------------------
$after = (Get-ScheduledTask -TaskName $TaskName).Actions[0]
Write-Host ""
Write-Host "改后:" -ForegroundColor Cyan
Write-Host "  Command:          $($after.Execute)"
Write-Host "  Arguments:        $($after.Arguments)"
Write-Host "  WorkingDirectory: $($after.WorkingDirectory)"
Write-Host ""
Write-Host "改动要重启引擎才生效:" -ForegroundColor Yellow
Write-Host "  Stop-ScheduledTask -TaskName $TaskName"
Write-Host "  Start-ScheduledTask -TaskName $TaskName"
