# 构建 plugins/examples 下的 Rust 插件，并把产物复制到各插件的 entry.file。
# 单一真源：plugin.json 的 id / entry.file。
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$envScript = Join-Path $repo 'config-ui-reactor\env.ps1'
if (Test-Path $envScript) { . $envScript }

$examples = Join-Path $repo 'plugins\examples'
$workspace = Join-Path $repo 'plugins'
$manifest = Join-Path $workspace 'Cargo.toml'
if (!(Test-Path $manifest)) {
    Write-Host "[FAIL] missing workspace manifest: $manifest"
    exit 1
}

Write-Host '[rust-plugins] cargo build --workspace --release'
cargo build --manifest-path $manifest --workspace --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$plugins = Get-ChildItem $examples -Directory | Where-Object {
    Test-Path (Join-Path $_.FullName 'Cargo.toml')
} | Sort-Object Name

foreach ($plugin in $plugins) {
    $jsonPath = Join-Path $plugin.FullName 'plugin.json'
    if (!(Test-Path $jsonPath)) { continue }
    $meta = Get-Content $jsonPath -Raw | ConvertFrom-Json
    if ($meta.entry.kind -ne 'exe') { continue }
    $entry = [string]$meta.entry.file
    $exeName = Split-Path $entry -Leaf
    $src = Join-Path $workspace (Join-Path 'target\release' $exeName)
    if (!(Test-Path $src)) {
        # cargo bin 名可能与 id 不同；尝试 <id>.exe
        $src = Join-Path $workspace (Join-Path 'target\release' ($meta.id + '.exe'))
    }
    if (!(Test-Path $src)) {
        Write-Host "[FAIL] built exe not found for $($meta.id): $src"
        exit 1
    }
    $dst = Join-Path $plugin.FullName $entry
    $dstDir = Split-Path $dst -Parent
    New-Item -ItemType Directory -Force -Path $dstDir | Out-Null
    Copy-Item $src $dst -Force
    Write-Host "[ok] $($meta.id) -> $entry"
}
Write-Host '[rust-plugins] done'
