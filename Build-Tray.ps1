[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    & node (Join-Path $PSScriptRoot 'scripts\setup-python.cjs')
    if ($LASTEXITCODE -ne 0) { throw 'Python runtime setup failed.' }
    if (-not (Test-Path -LiteralPath 'node_modules\electron')) {
        & npm.cmd ci
        if ($LASTEXITCODE -ne 0) { throw 'npm ci failed.' }
    }
    & npm.cmd run build
    if ($LASTEXITCODE -ne 0) { throw 'The web app build failed.' }
    & node (Join-Path $PSScriptRoot 'scripts\package-tray.cjs')
    if ($LASTEXITCODE -ne 0) { throw 'Electron packaging failed. See the error above for details.' }
    $taskCompiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    if (-not (Test-Path -LiteralPath $taskCompiler)) {
        $taskCompiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework\v4.0.30319\csc.exe'
    }
    $taskIcon = Join-Path $PSScriptRoot 'public\couch-cue.ico'
    & $taskCompiler /nologo /target:winexe /optimize+ '/out:Couch Cue.exe' "/win32icon:$taskIcon" /reference:System.Windows.Forms.dll (Join-Path $PSScriptRoot 'scripts\TrayLauncher.cs')
    if ($LASTEXITCODE -ne 0) { throw 'Tray app build failed. Quit the running tray app before rebuilding.' }
    Write-Host 'Ready: double-click Couch Cue.exe. Click its system tray icon to see the connect code.'
}
finally { Pop-Location }
