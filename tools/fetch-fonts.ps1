# tools/fetch-fonts.ps1 -- download the bundled fonts that are no longer tracked in git.
#
# Why: 2026-12-13 moved 5 font files (48 MB) out of the repository because they are
# third-party assets, not source. tools/fonts-manifest.json holds their sha256.
#
# Usage:
#   pwsh -NoProfile -File tools/fetch-fonts.ps1                # download from manifest.baseUrl
#   pwsh -NoProfile -File tools/fetch-fonts.ps1 -FromLocal D:\some\dir   # copy instead
#   pwsh -NoProfile -File tools/fetch-fonts.ps1 -Force          # re-fetch even if present
#
# Exit codes: 0 = every file present and verified; 1 = something is missing or corrupt.
param(
    [string]$Manifest = (Join-Path $PSScriptRoot 'fonts-manifest.json'),
    [string]$FromLocal = '',
    [switch]$Force
)
$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

if (!(Test-Path -LiteralPath $Manifest)) {
    Write-Host "[FAIL] manifest missing: $Manifest"
    exit 1
}

$spec = Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json
if (-not $spec.files -or $spec.files.Count -eq 0) {
    Write-Host '[FAIL] manifest has no files[]'
    exit 1
}

function Get-Sha256([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLower()
}

# Skip fast path: nothing to do when every file is already byte-identical.
$pending = @()
foreach ($f in $spec.files) {
    $dest = Join-Path $repoRoot ($f.path -replace '/', '\')
    if ((-not $Force) -and (Test-Path -LiteralPath $dest)) {
        if ((Get-Sha256 $dest) -eq $f.sha256) {
            Write-Host ("[ok]   " + $f.path)
            continue
        }
        Write-Host ("[stale] " + $f.path + " -- sha256 mismatch, re-fetching")
    }
    $pending += [PSCustomObject]@{ Spec = $f; Dest = $dest }
}

if ($pending.Count -eq 0) {
    Write-Host ("[ok] fonts ready: " + $spec.files.Count + " file(s)")
    exit 0
}

$failed = @()
foreach ($item in $pending) {
    $f = $item.Spec
    $dest = $item.Dest
    $dir = Split-Path -Parent $dest
    if (!(Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }

    $tmp = $dest + '.download'
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }

    if ($FromLocal) {
        $src = Join-Path $FromLocal (Split-Path -Leaf $dest)
        if (!(Test-Path -LiteralPath $src)) {
            $failed += ($f.path + ' (not in -FromLocal: ' + $src + ')')
            continue
        }
        Copy-Item -LiteralPath $src -Destination $tmp -Force
    } else {
        $url = $spec.baseUrl.TrimEnd('/') + '/' + (Split-Path -Leaf $dest)
        Write-Host ("[get]  " + $f.path)
        Write-Host ("       " + $url)
        try {
            Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing -TimeoutSec 300
        } catch {
            $failed += ($f.path + ' (download failed: ' + $_.Exception.Message + ')')
            if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
            continue
        }
    }

    $size = (Get-Item -LiteralPath $tmp).Length
    if ($size -ne $f.size) {
        $failed += ($f.path + " (size " + $size + " != expected " + $f.size + ")")
        Remove-Item -LiteralPath $tmp -Force
        continue
    }
    $sha = Get-Sha256 $tmp
    if ($sha -ne $f.sha256) {
        $failed += ($f.path + " (sha256 " + $sha.Substring(0,16) + "... != " + $f.sha256.Substring(0,16) + "...)")
        Remove-Item -LiteralPath $tmp -Force
        continue
    }

    Move-Item -LiteralPath $tmp -Destination $dest -Force
    Write-Host ("[ok]   " + $f.path + "  sha256=" + $sha.Substring(0,16))
}

if ($failed.Count -gt 0) {
    Write-Host ''
    Write-Host '[FAIL] fonts incomplete:'
    $failed | ForEach-Object { Write-Host ('  - ' + $_) }
    Write-Host ''
    Write-Host '       If the release asset does not exist yet, upload the 5 files listed in'
    Write-Host '       tools/fonts-manifest.json once, or hand them to -FromLocal <dir>.'
    exit 1
}

Write-Host ("[ok] fonts ready: " + $spec.files.Count + " file(s)")
exit 0
