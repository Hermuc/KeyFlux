# 把计划任务 KeyFlux 从 AHK 版切到 Rust 版，或切回。
#
# 用法（切换需要管理员，Status 不需要）：
#   .\switch-engine.ps1 -To Rust
#   .\switch-engine.ps1 -To Ahk
#   .\switch-engine.ps1 -To Status      # 默认值，可省略
#
# 🔴 早期这里写的是 `-Status`，但参数名是 `-To` ——
#    照文档敲会得到「找不到与参数名称 Status 匹配的参数」。
#    文档必须和实现一致，否则它比没有文档更浪费时间。
#
# 🔴 为什么必须原子切换：
#   kf-core/HOOK-CHAIN.md 实测证明，两个拦截型低级键盘钩子不能共存 ——
#   后装的先进链，先收到的一旦吞键就截断链，另一个完全收不到。
#   所以必须先停一个、再起另一个，中间的空窗期热键失效但键盘本身正常。

param(
  [Parameter(Mandatory = $false)]
  [ValidateSet('Rust', 'Ahk', 'Status')]
  [string]$To = 'Status',

  # 引擎 exe 路径（默认取仓库 debug 构建）
  [string]$RustExe = 'D:\Repos\KeyFlux-source\kf-engine\target\release\kf-engine.exe',

  # 生产配置（Rust 版读同一份 config.json）
  [string]$Config = 'D:\PortableApps\KeyFlux-compiled\data\config.json',

  # 日志落点
  [string]$Log = 'D:\PortableApps\KeyFlux-compiled\logs\kf-engine.log'
)

# 中文输出必须显式声明编码 —— cmd 在中文 Windows 上是 936 (GBK)，
# PowerShell 默认按 GBK 解释自己的 UTF-8 输出，中文全变 mojibake。
# 实测：不加这行时 936 代码页下显示 "��ǰ״̬"，加了才正常。
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8


$ErrorActionPreference = 'Stop'
$TaskName = 'KeyFlux'

function Show-Status {
  Write-Host '=== 当前状态 ===' -ForegroundColor Cyan

  $ahk = Get-Process -Name 'KeyFlux' -ErrorAction SilentlyContinue
  $rust = Get-Process -Name 'kf-engine' -ErrorAction SilentlyContinue

  Write-Host ('  AHK  引擎: ' + $(if ($ahk) { "运行中 PID $($ahk.Id -join ',')" } else { '未运行' }))
  Write-Host ('  Rust 引擎: ' + $(if ($rust) { "运行中 PID $($rust.Id -join ',')" } else { '未运行' }))

  if ($ahk -and $rust) {
    Write-Host '  ⚠ 两个引擎同时在跑 —— 钩子链会互相踩踏（见 HOOK-CHAIN.md）' -ForegroundColor Red
  }

  $t = schtasks /Query /TN $TaskName /XML 2>$null
  if ($LASTEXITCODE -eq 0) {
    # 🔴 必须先把输出拼成**一个**字符串。
    #
    # `schtasks /XML` 返回的是字符串数组（每行一个元素）。
    # 对数组用 `-match` 会返回匹配的**元素数组**，而 `$Matches` 只反映
    # 最后一次匹配 —— 实测结果是 `不能为空数组建立索引`，
    # 整个 Status 模式崩掉，且报错和真正的原因毫无关系。
    $xml = ($t | Out-String)
    $cmd = if ($xml -match '<Command>(.*?)</Command>') { $Matches[1] } else { '?' }
    $arg = if ($xml -match '<Arguments>(.*?)</Arguments>') { $Matches[1] } else { '（无参数）' }
    Write-Host "  计划任务: $cmd $arg"
  } else {
    Write-Host '  计划任务: 查询失败（需管理员）' -ForegroundColor Yellow
  }
}

function Stop-Both {
  foreach ($n in @('KeyFlux', 'kf-engine')) {
    $p = Get-Process -Name $n -ErrorAction SilentlyContinue
    if ($p) {
      Write-Host "  停止 $n (PID $($p.Id -join ','))"
      $p | Stop-Process -Force -ErrorAction SilentlyContinue
      Start-Sleep -Milliseconds 400
    }
  }
}

function Set-TaskToRust {
  if (-not (Test-Path $RustExe)) {
    throw "Rust 引擎不存在: $RustExe`n先构建: cargo build --release --manifest-path D:\Repos\KeyFlux-source\kf-engine\Cargo.toml"
  }
  if (-not (Test-Path $Config)) { throw "配置不存在: $Config" }

  # 🔴 补齐引擎的**同目录依赖** —— 不补就等于砍掉一半功能。
  #
  # `cargo build` 只产出 kf-engine.exe，但引擎运行时要两个同目录的东西：
  #
  #   1. `KeyFlux-CommandInput.exe` —— 命令框。缺了它 `ensure_running()`
  #      失败，缩写会话（CapsLock 弹框、字符回显、候选）**全部空转**。
  #   2. `font\font.ttf` —— 命令框字体。缺了它命令框起不来或回落系统字体。
  #   3. `sound\*.wav` —— 命令框音效（弹出/取消/按键）。缺了它**静默无声**。
  #
  # 🔴 `sound\` 是 Round 89f 补的。用户反馈「弹出命令框本来有音效，重构后没了」：
  #
  #    `command-input/src/win/resources.rs:36` 解析音效路径为
  #    `exe_dir.join("sound").join(name)` —— 相对**命令框 exe 自己**的目录。
  #    `audio.rs:3` 又用 `SND_NODEFAULT`，文件缺失时**静默失败**（不报错、不弹窗），
  #    所以症状是「没声音」而不是「报错」。
  #
  #    实测：`target\release\sound\` 不存在，`KeyFlux-compiled\bin\sound\` 有 4 个 wav。
  #    引擎从 target\release\ 启动命令框，命令框就在那里找 sound\，找不到。
  #
  # 实测：`target\release\` 里只有 kf-engine.exe，直接切过去会看到
  # `! 命令框不存在: ...\target\release\KeyFlux-CommandInput.exe`。
  $rustDir = Split-Path $RustExe -Parent
  $srcBin = 'D:\PortableApps\KeyFlux-compiled\bin'
  foreach ($name in @('KeyFlux-CommandInput.exe')) {
    $dst = Join-Path $rustDir $name
    if (-not (Test-Path $dst)) {
      $src = Join-Path $srcBin $name
      if (Test-Path $src) {
        Copy-Item $src $dst -Force
        Write-Host "  补齐依赖: $name"
      } else {
        Write-Host "  ⚠ 找不到 $name（源 $src 不存在）—— 缩写会话将不可用" -ForegroundColor Yellow
      }
    }
  }
  foreach ($sub in @('font', 'sound')) {
    $srcSub = Join-Path $srcBin $sub
    $dstSub = Join-Path $rustDir $sub
    if ((Test-Path $srcSub) -and -not (Test-Path $dstSub)) {
      Copy-Item $srcSub $dstSub -Recurse -Force
      Write-Host "  补齐依赖: $sub\"
    }
  }

  # 与 AHK 版同样的形态：cmd.exe /c if exist <exe> start "" <exe> <args>
  # 这样任务属性里能直接看到完整命令行，便于回滚时比对。
  #
  # 🔴 必须显式设 KF_ALLOW_INPUT=1 和 KF_EXEC_DRY=0（Round 89c）。
  #
  #    `WinExecutor::from_env()`（winexec.rs:717-731）默认是
  #    `allow_input=false` + `dry_run=true` —— 那是开发期防误注入的开关，
  #    **AHK 版没有对应物**。
  #
  #    漏掉它的后果不是「某个键不灵」，而是**所有动作都不执行**：
  #    热键、缩写命令、插件动作全部返回
  #    `input injection disabled (set KF_ALLOW_INPUT=1 to enable)`。
  #    而控制台仍会打印「▶ 执行 [...] 完成」—— 那只是流程跑完，不是真的发出去了。
  #
  #    实测：不设变量时 `--exec-test F 模式:singlePress` 直接失败。
  $inner = 'if exist "{0}" set "KF_ALLOW_INPUT=1" && set "KF_EXEC_DRY=0" && start "" "{0}" --config "{1}" --log "{2}" --intercept' -f $RustExe, $Config, $Log
  $action = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument ("/c $inner") `
    -WorkingDirectory 'D:\PortableApps\KeyFlux-compiled'

  Write-Host '  写入计划任务（Rust 版，--intercept）'
  Set-ScheduledTask -TaskName $TaskName -Action $action | Out-Null
}

function Set-TaskToAhk {
  $ahkExe = 'D:\PortableApps\KeyFlux-compiled\KeyFlux.exe'
  $inner = 'if exist "{0}" start "" "{0}"' -f $ahkExe
  $action = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument ("/c $inner") `
    -WorkingDirectory 'D:\PortableApps\KeyFlux-compiled'

  Write-Host '  写入计划任务（AHK 版，回滚）'
  Set-ScheduledTask -TaskName $TaskName -Action $action | Out-Null
}

switch ($To) {
  'Status' { Show-Status }

  'Rust' {
    Write-Host '=== 切换到 Rust 引擎 ===' -ForegroundColor Cyan
    Write-Host '  🔴 空窗期：热键失效，但打字/鼠标/系统快捷键正常。' -ForegroundColor Yellow
    Stop-Both
    Set-TaskToRust
    Start-ScheduledTask -TaskName $TaskName
    Start-Sleep -Seconds 3
    Show-Status
  }

  'Ahk' {
    Write-Host '=== 回滚到 AHK 引擎 ===' -ForegroundColor Cyan
    Stop-Both
    Set-TaskToAhk
    Start-ScheduledTask -TaskName $TaskName
    Start-Sleep -Seconds 3
    Show-Status
  }
}
