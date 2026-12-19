# Unsafe-surface audit for the KeyFlux Rust crates.
#
# WHY THIS EXISTS:
#   This script counts the Rust sources we own (`src/`, `examples/` and `tests/`
#   of each crate), then compares the result with a checked-in baseline so the
#   unsafe surface can only go DOWN.
#
# SCOPE:
#   Scans `src/` + `examples/` + `tests/` of every crate listed in `$crates`:
#   vendor/kf-win-ffi, kf-core, kf-engine, command-input, config-ui-reactor,
#   config-ui-gpui, kf-win, kf-log, kf-plugin-host, kf-plugin-protocol,
#   kf-plugin-sdk, launcher, devtools.
#   The ONLY whitelisted unsafe carrier is `vendor/kf-win-ffi` (thin Win32 FFI
#   primitives; baseline 19 sites = 18 blocks + 1 fn, may only go DOWN). Every
#   other crate (including `kf-win`, the safe wrapper layer) is at 0 sites and
#   carries `[lints.rust] unsafe_code = "forbid"`; examples and tests are
#   audited too.
#
# WHAT IS COUNTED:
#   - unsafe blocks      `unsafe {`
#   - unsafe functions   `unsafe fn`
#   - unsafe impls       `unsafe impl`
#   - unsafe externs     `unsafe extern`
#   Line comments (`// ...`) are stripped before matching so prose does not
#   inflate the count. Block comments are not stripped; keep them rare.
#
# RATCHET METRIC:
#   sites = blocks + fn + impl + extern.
#   Why not blocks alone: converting `unsafe fn` into a safe fn with one
#   inner `unsafe { ... }` lowers the unsafe region but *raises* the block
#   count by one. The sum is neutral for that mechanical refactor, so the
#   ratchet does not punish a real improvement.
#
# USAGE:
#   pwsh -File tools/unsafe-audit.ps1                  # check against baseline
#   pwsh -File tools/unsafe-audit.ps1 -WriteBaseline   # re-record after a drop
#
# EXIT CODES:
#   0 = every crate is at or below its baseline
#   1 = a crate grew, a crate is missing from the baseline, or baseline missing
#
# CONVENTION: ASCII-only (PowerShell 5.1 misparses non-BOM UTF-8).

param(
  [switch]$WriteBaseline,
  [string]$Baseline = ''
)

$ErrorActionPreference = 'Continue'

. (Join-Path $PSScriptRoot 'lib\kf-tools.ps1')
$repo = Get-KfRepoRoot

if ([string]::IsNullOrEmpty($Baseline)) {
  $Baseline = Join-Path $repo 'tools\unsafe-baseline.json'
}

$crates = @(
  'vendor/kf-win-ffi',
  'kf-core',
  'kf-engine',
  'command-input',
  'config-ui-reactor',
  'config-ui-gpui',
  'kf-win',
  'kf-log',
  'kf-plugin-host',
  'kf-plugin-protocol',
  'kf-plugin-sdk',
  'launcher',
  'devtools'
)

$rows = @()

foreach ($crate in $crates) {
  $src = Join-Path $repo (Join-Path $crate 'src')
  if (!(Test-Path -LiteralPath $src)) { continue }
  $examples = Join-Path $repo (Join-Path $crate 'examples')
  $tests = Join-Path $repo (Join-Path $crate 'tests')

  $files = 0
  $lines = 0
  $blocks = 0
  $fns = 0
  $impls = 0
  $externs = 0

  $rsFiles = @()
  $rsFiles += Get-ChildItem -LiteralPath $src -Recurse -Filter '*.rs' -ErrorAction SilentlyContinue
  if (Test-Path -LiteralPath $examples) {
    $rsFiles += Get-ChildItem -LiteralPath $examples -Recurse -Filter '*.rs' -ErrorAction SilentlyContinue
  }
  if (Test-Path -LiteralPath $tests) {
    $rsFiles += Get-ChildItem -LiteralPath $tests -Recurse -Filter '*.rs' -ErrorAction SilentlyContinue
  }
  foreach ($file in $rsFiles) {
    $files++
    foreach ($line in (Get-Content -LiteralPath $file.FullName -ErrorAction SilentlyContinue)) {
      $lines++
      $code = $line -replace '//.*$', ''
      $blocks += ([regex]::Matches($code, 'unsafe\s*\{')).Count
      $fns += ([regex]::Matches($code, 'unsafe\s+fn\s+')).Count
      $impls += ([regex]::Matches($code, 'unsafe\s+impl')).Count
      $externs += ([regex]::Matches($code, 'unsafe\s+extern')).Count
    }
  }

  $rows += [pscustomobject]@{
    crate         = $crate
    files         = $files
    lines         = $lines
    unsafe_blocks = $blocks
    unsafe_fn     = $fns
    unsafe_impl   = $impls
    unsafe_extern = $externs
    unsafe_sites  = $blocks + $fns + $impls + $externs
  }
}

$totalSites = ($rows | Measure-Object -Property unsafe_sites -Sum).Sum

Write-Host ''
Write-Host 'Unsafe surface (src + examples + tests; vendor/kf-win-ffi is the only whitelisted crate)'
$rows | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
Write-Host ("TOTAL unsafe sites (blocks + fn + impl + extern): {0}" -f $totalSites)
Write-Host ''

if ($WriteBaseline) {
  $crateMap = [ordered]@{}
  foreach ($row in $rows) {
    $crateMap[$row.crate] = [ordered]@{
      blocks = [int]$row.unsafe_blocks
      fn     = [int]$row.unsafe_fn
      impl   = [int]$row.unsafe_impl
      extern = [int]$row.unsafe_extern
      sites  = [int]$row.unsafe_sites
    }
  }
  $obj = [ordered]@{
    _metric      = 'unsafe_sites = unsafe_blocks + unsafe_fn + unsafe_impl + unsafe_extern'
    _total_sites = [int]$totalSites
    crates       = $crateMap
  }
  $obj | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $Baseline -Encoding utf8
  Write-Host ("[OK] baseline written: {0}" -f $Baseline)
  exit 0
}

if (!(Test-Path -LiteralPath $Baseline)) {
  Write-Host ("[FAIL] baseline not found: {0}" -f $Baseline)
  Write-Host '       run: pwsh -File tools/unsafe-audit.ps1 -WriteBaseline'
  exit 1
}

$baselineData = Get-Content -LiteralPath $Baseline -Raw | ConvertFrom-Json
$failed = $false

foreach ($row in $rows) {
  $entry = $baselineData.crates.PSObject.Properties[$row.crate]
  if ($null -eq $entry) {
    Write-Host ("[FAIL] {0}: no baseline entry (new crate?)" -f $row.crate)
    $failed = $true
    continue
  }
  $allowed = [int]$entry.Value.sites
  if ($row.unsafe_sites -gt $allowed) {
    Write-Host ("[FAIL] {0}: unsafe sites {1} > baseline {2}" -f $row.crate, $row.unsafe_sites, $allowed)
    $failed = $true
  }
  elseif ($row.unsafe_sites -lt $allowed) {
    Write-Host ("[INFO] {0}: unsafe sites {1} < baseline {2} (re-record to lock the win)" -f $row.crate, $row.unsafe_sites, $allowed)
  }
}

if ($failed) {
  Write-Host '[FAIL] unsafe surface grew; explain it or refactor it back down.'
  exit 1
}

Write-Host '[OK] unsafe surface is at or below baseline.'
exit 0
