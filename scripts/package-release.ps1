param(
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

$releaseDir = Join-Path $PSScriptRoot "..\target\release"
$standaloneExe = Join-Path $releaseDir "pubg-replay-manager.exe"

if (-not (Test-Path $standaloneExe)) {
    throw "Release binary not found at $standaloneExe. Run 'cargo build --release --bin pubg-replay-manager' first."
}

$distRoot = Join-Path (Join-Path $PSScriptRoot "..") $OutDir
if (Test-Path $distRoot) {
    Remove-Item -Recurse -Force $distRoot
}
New-Item -ItemType Directory -Path $distRoot -Force | Out-Null

$destExe = Join-Path $distRoot "pubg-replay-manager.exe"
Copy-Item -Force $standaloneExe $destExe

$hash = (Get-FileHash -Path $destExe -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  pubg-replay-manager.exe" | Set-Content -Path (Join-Path $distRoot "SHA256SUMS.txt") -Encoding UTF8

$sizeMb = [Math]::Round((Get-Item $destExe).Length / 1MB, 2)
Write-Host "Packaged single standalone executable -> $destExe ($sizeMb MB)"
Write-Host "SHA256: $hash"
