[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    & node (Join-Path $PSScriptRoot 'scripts\setup-python.cjs')
    if ($LASTEXITCODE -ne 0) { throw 'Python runtime setup failed.' }
    if (-not (Test-Path -LiteralPath 'node_modules\vite')) {
        & npm.cmd ci
        if ($LASTEXITCODE -ne 0) { throw 'npm ci failed.' }
    }
    & npm.cmd run build
    if ($LASTEXITCODE -ne 0) { throw 'The web app build failed.' }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'Rust (cargo) is required to build the Rune desktop app. Install it from https://rustup.rs and re-run Build-Tray.ps1.'
    }
    Push-Location -LiteralPath (Join-Path $PSScriptRoot 'desktop')
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw 'Rune desktop build failed. See the error above for details.' }
    }
    finally { Pop-Location }
    $builtExe = Join-Path $PSScriptRoot 'desktop\target\release\couch-cue.exe'
    $targetExe = Join-Path $PSScriptRoot 'Couch Cue.exe'
    try {
        Copy-Item -LiteralPath $builtExe -Destination $targetExe -Force
    }
    catch {
        throw 'Could not replace Couch Cue.exe. Right-click the Couch Cue tray icon, choose "Quit Couch Cue", wait for it to exit, then rebuild.'
    }
    Write-Host 'Ready: double-click Couch Cue.exe. Click its system tray icon to see the connect code.'
}
finally { Pop-Location }
