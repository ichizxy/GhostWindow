[CmdletBinding()]
param([switch]$Offline)
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    $flags = @('--release','--locked')
    if ($Offline) { $flags += '--offline' }
    cargo build @flags --target-dir target
    if ($LASTEXITCODE) { throw "cargo build failed: $LASTEXITCODE" }
    if ((Test-Path 'runtime/A2/lease*.json') -or (Test-Path 'runtime/A2/freeze*.json')) {
        throw 'Pending recovery. Release the window or recover with the existing GhostA2.exe before replacing it.'
    }
    New-Item -ItemType Directory -Path release -Force | Out-Null
    Copy-Item -LiteralPath target/release/GhostA2.exe -Destination release/GhostA2.exe -Force
    Get-Item -LiteralPath release/GhostA2.exe
} finally {
    Pop-Location
}
