# Parity harness (P0) -- differential gate for the Rust migration.
#
# WHY THIS EXISTS:
#   docs/plan-rust-migration.md replaces the Go generator with a Rust one. A byte-exact
#   comparison against a frozen reference is the safety net that keeps the two
#   implementations from drifting -- i.e. it turns "two unguarded copies" into a
#   *guarded mirror* instead of a second source of truth.
#
# USAGE:
#   pwsh -File tools/parity/run_parity.ps1                 # check bin/settings.exe vs reference
#   pwsh -File tools/parity/run_parity.ps1 -Exe <path>     # check a specific implementation
#   pwsh -File tools/parity/run_parity.ps1 -Capture        # (re)record reference from -Exe
#
# CONVENTION:
#   ASCII-only on purpose -- `pwsh -File` misreads non-BOM UTF-8.
#   Exit 0 = all pass, 1 = any mismatch/error. Final line is ASCII: "PARITY: n/n PASS [MODE]".
#   Repo root, sandbox creation, SHA256 and the determinism gate come from
#   tools/lib/kf-tools.ps1 (shared with run_api_parity.ps1 / cargo-gates.ps1).
#
# NOTE 1: -Capture refuses to record when an artifact is not byte-deterministic across two runs
#   (the historical Go renderer had map-iteration nondeterminism for configs with ties; the corpus
#   was kept free of those -- cf. golden_test.go, retired with the Go backend 2026-10-06 / 36ccb83).
#
# NOTE 2: artifacts per item are declared in manifest.json ("artifacts"): plan (DumpPlan) and
#   skin (bin/CommandInputSkin.txt via CommandInputSkin.tmpl). The AHK artifact was removed
#   when the AHK engine was retired (2026-12-01).

param(
  [string]$Exe = '',
  [switch]$Capture,
  # Optional artifact filter (e.g. -Kinds plan). Used while the Rust settings.exe is being built
  # incrementally: only the already-implemented artifacts can be compared, the rest would fail
  # by design. Empty = every artifact declared per item in manifest.json.
  [string[]]$Kinds = @()
)

$ErrorActionPreference = 'Stop'

$here = $PSScriptRoot
# Shared helpers (repo root / %TEMP% sandbox / SHA256 / determinism gate).
. (Join-Path (Split-Path -Parent $here) 'lib\kf-tools.ps1')
$repo = Get-KfRepoRoot
if ([string]::IsNullOrEmpty($Exe)) { $Exe = Join-Path $repo 'bin\settings.exe' }
if (!(Test-Path $Exe)) { Write-Host "PARITY: 0/0 FAIL [exe not found: $Exe]"; exit 1 }

$manifest = Get-Content -Raw -Encoding UTF8 (Join-Path $here 'manifest.json') | ConvertFrom-Json
$skinTemplate = Join-Path $repo $manifest.skinTemplate
$refDir = Join-Path $here 'reference'
# Guard: the factory corpus is the frozen copy of repo data/config.json. A silent drift means
# the parity gate keeps testing an obsolete factory config and still reports PASS.
$dataCfg = Join-Path $repo 'data\config.json'
$factoryCfg = Join-Path $here 'corpus\factory\config.json'
if ((Test-Path $dataCfg) -and (Test-Path $factoryCfg)) {
  $src = ([System.IO.File]::ReadAllText($dataCfg)) -replace "`r`n", "`n"
  $copy = ([System.IO.File]::ReadAllText($factoryCfg)) -replace "`r`n", "`n"
  if ($src.TrimEnd() -ne $copy.TrimEnd()) {
    Write-Host 'PARITY: 0/0 FAIL [corpus/factory/config.json is stale vs data/config.json]'
    exit 1
  }
}
# Unique work dir per run (New-KfSandbox): two concurrent invocations must not clobber
# each other's scratch tree (the dir is deleted on start, so a fixed name is a foot-gun).
$work = New-KfSandbox 'kfparity'

# Artifact kinds: id -> @{ Work = file name inside the item work dir; Ref = reference file suffix }
$ArtifactMap = @{
  plan = @{ Work = 'plan.json';   Ref = 'plan.json' }
  skin = @{ Work = 'skin.txt';    Ref = 'skin.txt' }
}

# Produce one artifact; returns the child exit code (0 = ok).
# Mirrors the runtime pipeline: DumpPlan / GenerateAHK both Preprocess + set BehaviorCatalog.
function Invoke-Produce([string]$Kind, [string]$Cfg, [string]$Out) {
  switch ($Kind) {
    'plan' { & $Exe DumpPlan $Cfg $Out | Out-Null; return $LASTEXITCODE }
    'skin' { & $Exe GenerateAHK $Cfg $skinTemplate $Out | Out-Null; return $LASTEXITCODE }
    default { return 127 }
  }
}

$total = 0
$pass = 0
# ArrayList (not @()): Assert-KfDeterministic appends the drift message itself.
$fail = New-Object System.Collections.ArrayList

Push-Location $repo
try {
  foreach ($item in $manifest.items) {
    $name = $item.name
    $total++
    $itemKinds = @($item.artifacts)
    # 2026-12-01: 'ahk' 已从产物类型中移除（AHK 引擎退场，keyflux.tmpl 已删）。
    # 现在只有 plan（DumpPlan 投影）与 skin（命令框皮肤）两种。
    if ($itemKinds.Count -eq 0) { $itemKinds = @('plan', 'skin') }
    if ($Kinds.Count -gt 0) { $itemKinds = @($itemKinds | Where-Object { $Kinds -contains $_ }) }
    if ($itemKinds.Count -eq 0) { continue }

    $itemWork = Join-Path $work $name
    New-Item -ItemType Directory -Force -Path $itemWork | Out-Null
    Copy-Item (Join-Path $here $item.config) (Join-Path $itemWork 'config.json') -Force
    if (($item.PSObject.Properties.Name -contains 'plugins') -and $item.plugins) {
      $dst = Join-Path $itemWork 'plugins'
      New-Item -ItemType Directory -Force -Path $dst | Out-Null
      Copy-Item (Join-Path (Join-Path $repo $item.plugins) '*') $dst -Recurse -Force
    }

    $cfg = Join-Path $itemWork 'config.json'
    $ok = $true
    $outs = @{}
    foreach ($kind in $itemKinds) {
      if (-not $ArtifactMap.ContainsKey($kind)) { [void]$fail.Add("$name : unknown artifact '" + $kind + "'"); $ok = $false; break }
      $outs[$kind] = Join-Path $itemWork $ArtifactMap[$kind].Work
      $code = Invoke-Produce $kind $cfg $outs[$kind]
      if ($code -ne 0) { [void]$fail.Add("$name : " + $kind + " exit " + $code); $ok = $false }
    }
    if (!$ok) { continue }

    if ($Capture) {
      $deterministic = $true
      foreach ($kind in $itemKinds) {
        $second = Join-Path $itemWork ('second-' + $ArtifactMap[$kind].Work)
        $code = Invoke-Produce $kind $cfg $second
        if ($code -ne 0) {
          [void]$fail.Add("$name : " + $kind + " exit " + $code + " (2nd run)")
          $deterministic = $false
        }
        elseif (-not (Assert-KfDeterministic $outs[$kind] $second -Message ("$name : NONDETERMINISTIC [" + $kind + "] (reference not recorded)") -Collect $fail)) {
          $deterministic = $false
        }
      }
      if (!$deterministic) { continue }
      New-Item -ItemType Directory -Force -Path $refDir | Out-Null
      foreach ($kind in $itemKinds) {
        Copy-Item $outs[$kind] (Join-Path $refDir ($name + '.' + $ArtifactMap[$kind].Ref)) -Force
      }
      $pass++
    }
    else {
      $bad = @()
      foreach ($kind in $itemKinds) {
        $ref = Join-Path $refDir ($name + '.' + $ArtifactMap[$kind].Ref)
        if (!(Test-Path $ref)) { $bad += ($kind + '(no-ref)'); continue }
        if ((Get-KfSha256 $outs[$kind]) -ne (Get-KfSha256 $ref)) { $bad += $kind }
      }
      if ($bad.Count -eq 0) { $pass++ } else { [void]$fail.Add("$name : MISMATCH [" + ($bad -join ',') + "]") }
    }
  }
}
finally {
  Pop-Location
  if (Test-Path $work) { Remove-Item -Recurse -Force $work }
}

$mode = if ($Capture) { 'CAPTURE' } else { 'CHECK' }
if ($fail.Count -gt 0) {
  $fail | ForEach-Object { Write-Host "  - $_" }
  Write-Host "PARITY: $pass/$total PASS [$mode] FAIL"
  exit 1
}
Write-Host "PARITY: $pass/$total PASS [$mode]"
exit 0
