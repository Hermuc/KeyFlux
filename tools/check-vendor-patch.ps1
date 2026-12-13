# check-vendor-patch.ps1 -- verify the vendored windows-reactor patches are intact.
#
# Why: PATCHES.md:8-10 states the patches are invisible to the compiler, the
# tests and CI (dependency crates get --cap-lints allow, and nothing compares
# against upstream). A patch that gets dropped or overwritten produces no
# signal at all. This script supplies that missing signal for "accidental
# change", not for "divergence from upstream" -- for the latter, re-run the
# tarball comparison described in PATCHES.md section 5.
#
# Usage:  pwsh -NoProfile -File tools/check-vendor-patch.ps1 [-Update]
#         -Update  re-records the manifest (only after an intentional change)
# 🔴 2026-12-13 修：脚本一直用 `if ($Update)` 判断重录，但**没有 param 声明** ⇒
#    `pwsh -File ... -Update` 传进来的开关落进 $args，`$Update` 恒为 $null，
#    于是「-Update 重录」从来没生效过（实测：改了补丁文件后加 -Update 仍报 FAIL）。
param([switch]$Update)
$ErrorActionPreference = 'Stop'

$root    = Join-Path $PSScriptRoot '..\config-ui-reactor\vendor\windows-reactor'
$root    = (Resolve-Path -LiteralPath $root).Path
$manifest = Join-Path $root '.vendor-patch-manifest.txt'

if (!(Test-Path -LiteralPath $manifest)) {
    Write-Host "VENDOR PATCH: FAIL [manifest missing: $manifest]"
    exit 1
}

$entries = @()
foreach ($line in (Get-Content -LiteralPath $manifest)) {
    if ($line -match '^\s*#' -or $line.Trim() -eq '') { continue }
    if ($line -match '^([0-9a-f]{64})\s+(.+)$') {
        $entries += [PSCustomObject]@{ Sha = $Matches[1]; Rel = $Matches[2].Trim() }
    }
}

if ($entries.Count -eq 0) {
    Write-Host "VENDOR PATCH: FAIL [manifest has no entries]"
    exit 1
}

$bad = @()
foreach ($e in $entries) {
    $p = Join-Path $root ($e.Rel -replace '/', '\')
    if (!(Test-Path -LiteralPath $p)) {
        $bad += "missing: $($e.Rel)"
        continue
    }
    $sha = (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLower()
    if ($sha -ne $e.Sha) {
        $bad += "changed: $($e.Rel)"
    }
}

if ($Update) {
    $lines = @(
        '# windows-reactor 补丁文件基线',
        '#',
        '# 用途：PATCHES.md 第三节列出的 8 个补丁文件，任何改动/丢失都应被 check-vendor-patch 发现。',
        '#',
        '# 为什么需要：PATCHES.md:8-10 自述「补丁对编译器、测试、CI 全都是不可见的',
        '# （依赖 crate 会被 --cap-lints allow，且没有任何闸门比对上游）」——',
        '# 补丁丢了或被覆盖了不会有任何提示。本基线补上「防意外改动」这一层。',
        '#',
        '# ⚠️ 这只是「防意外改动」，不是「与上游的真差异」。后者仍需按 PATCHES.md',
        '#    第五节脚本拉上游 tarball 比对。',
        '#',
        '# 路径口径：相对 vendor 根。（PATCHES.md 里混用了「相对 vendor 根」与「相对 src」',
        '# 两种写法，例如 P4 写 src/generated.rs 而 P2 写 native/winui/generated.rs。）',
        '#',
        '# 更新时机：PATCHES.md 第三节有变动时同步重录。',
        ''
    )
    foreach ($e in $entries) {
        $p = Join-Path $root ($e.Rel -replace '/', '\')
        $sha = (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLower()
        $lines += "$sha  $($e.Rel)"
    }
    [System.IO.File]::WriteAllText($manifest, (($lines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "VENDOR PATCH: manifest re-recorded ($($entries.Count) entries)"
    exit 0
}

if ($bad.Count -eq 0) {
    Write-Host "VENDOR PATCH: PASS ($($entries.Count) files intact)"
    exit 0
}

$bad | ForEach-Object { Write-Host "  $_" }
Write-Host "VENDOR PATCH: FAIL"
Write-Host "  hint: if the change was intentional, update PATCHES.md section 3 and run with -Update"
exit 1
