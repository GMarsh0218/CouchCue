<#
.SYNOPSIS
Build and start Couch Cue with a Deluge TorrentAPI connection.
.EXAMPLE
.\Start-Deluge.ps1
.EXAMPLE
.\Start-Deluge.ps1 -ApiUrl 'http://127.0.0.1:8190'
#>
[CmdletBinding()]
param(
    [string]$ApiUrl
)

$ErrorActionPreference = 'Stop'
$taskOriginalUrl = $env:TORRENT_API_URL

Push-Location -LiteralPath $PSScriptRoot
try {
    $taskNpm = Get-Command npm.cmd -ErrorAction SilentlyContinue
    if (-not $taskNpm) {
        throw 'Node.js and npm are required. Install Node.js 20+ and reopen PowerShell.'
    }

    $taskUri = $null
    if ($PSBoundParameters.ContainsKey('ApiUrl') -and
        (-not [Uri]::TryCreate($ApiUrl, [UriKind]::Absolute, [ref]$taskUri) -or
        $taskUri.Scheme -notin @('http', 'https') -or
        $taskUri.UserInfo -or $taskUri.Query -or $taskUri.Fragment)) {
        throw 'Use an HTTP or HTTPS TorrentAPI base URL without credentials or query parameters.'
    }

    Write-Host 'Enable the TorrentAPI plugin and configure TORRENT_API_TOKEN in .env before sending movies.'

    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'node_modules'))) {
        & $taskNpm.Name ci
        if ($LASTEXITCODE -ne 0) { throw 'npm ci failed. See the error above.' }
    }
    & $taskNpm.Name run build
    if ($LASTEXITCODE -ne 0) { throw 'The app build failed. See the error above.' }

    if ($PSBoundParameters.ContainsKey('ApiUrl')) { $env:TORRENT_API_URL = $ApiUrl }

    Write-Host 'Starting Couch Cue. Refresh the app after it starts. Press Ctrl+C to stop.'
    # Python loads the saved API URL and token from .env.
    & node (Join-Path $PSScriptRoot 'scripts/python.cjs') server.py
    if ($LASTEXITCODE -ne 0) { throw 'Couch Cue stopped with an error. See the message above.' }
}
finally {
    $env:TORRENT_API_URL = $taskOriginalUrl
    Pop-Location
}
