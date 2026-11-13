<#
.SYNOPSIS
  Build Audio Chill and publish the release to the release server.

.DESCRIPTION
  1. cargo tauri build (setup.exe + .msi) unless -SkipBuild.
  2. Stages the three files users get: setup.exe, .msi and the portable exe.
  3. Publishes them to the release server, as documented at
     {release server}/api/apps/docs (base from PROD_VPS_URL, env or .env; never printed):
       POST /api/apps/upload-session  -> uploadUrl   (per file)
       PUT  <uploadUrl>                -> Drive file id (raw bytes, straight to Google)
       POST /api/apps/release          { app, version, files[{id,name,size,sha256}] }

  The token is read from $env:PROD_CLOUD_TOKEN, or from PROD_CLOUD_TOKEN=... in
  the repository's .env (git-ignored). It is never printed.

.EXAMPLE
  ./scripts/release.ps1
  ./scripts/release.ps1 -SkipBuild
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$Slug = 'audio-multiout'
$Root = Split-Path -Parent $PSScriptRoot

function Get-Base {
    # The release server's base URL. Never printed.
    $b = $env:PROD_VPS_URL
    if (-not $b) {
        $f = Join-Path $Root '.env'
        if (Test-Path $f) { foreach ($l in Get-Content $f) { if ($l -match '^\s*PROD_VPS_URL\s*=\s*(.+?)\s*$') { $b = $Matches[1].Trim('"', "'") } } }
    }
    if (-not $b) { throw 'PROD_VPS_URL is not set (environment variable or .env).' }
    return $b.TrimEnd('/')
}
$Base = Get-Base

function Get-Token {
    if ($env:PROD_CLOUD_TOKEN) { return $env:PROD_CLOUD_TOKEN }
    $envFile = Join-Path $Root '.env'
    if (Test-Path $envFile) {
        foreach ($line in Get-Content $envFile) {
            if ($line -match '^\s*PROD_CLOUD_TOKEN\s*=\s*(.+?)\s*$') { return $Matches[1].Trim('"', "'") }
        }
    }
    throw 'PROD_CLOUD_TOKEN is not set (environment variable or .env).'
}

function Get-Version {
    $conf = Get-Content (Join-Path $Root 'gui/src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json
    return $conf.version
}

# the release server answers every error as { "error": "..." }; surface that, not a stack trace.
function Invoke-ProdCloud([string]$Path, $Body, [string]$Token) {
    $json = $Body | ConvertTo-Json -Depth 6 -Compress
    try {
        return Invoke-RestMethod -Method Post -Uri "$Base$Path" -ContentType 'application/json' -TimeoutSec 60 `
            -Headers @{ authorization = "Bearer $Token" } -Body ([Text.Encoding]::UTF8.GetBytes($json))
    } catch {
        $msg = $_.ErrorDetails.Message
        $code = $_.Exception.Response.StatusCode.value__
        if ($code -eq 409) {
            throw "the release server ($code): $msg - if this is about Google, open the release server's /cloud page and press 'Connect Google account'."
        }
        throw "the release server $Path failed ($code): $msg"
    }
}

$version = Get-Version
Write-Host "Audio Chill $version"

if (-not $SkipBuild) {
    Push-Location (Join-Path $Root 'gui/src-tauri')
    try {
        cargo tauri build
        if ($LASTEXITCODE -ne 0) { throw "cargo tauri build failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
}

# Stage the files under the names every previous release used.
$release = Join-Path $Root 'target/release'
$out = Join-Path $release "publish-$version"
New-Item -ItemType Directory -Force $out | Out-Null
$files = @(
    @{ From = "bundle/nsis/Audio Chill_${version}_x64-setup.exe"; To = "Audio.Chill_${version}_x64-setup.exe" },
    @{ From = "bundle/msi/Audio Chill_${version}_x64_en-US.msi";  To = "Audio.Chill_${version}_x64_en-US.msi" },
    @{ From = 'audio-multiout-gui.exe';                            To = "AudioChill_${version}_x64-portable.exe" }
)
foreach ($f in $files) {
    $src = Join-Path $release $f.From
    if (-not (Test-Path $src)) { throw "missing build output: $src" }
    Copy-Item $src (Join-Path $out $f.To) -Force
}

# ---- publish to the release server ---------------------------------------------------
$token = Get-Token
Write-Host 'Checking the the release server account'
$who = Invoke-RestMethod -Uri "$Base/api/apps/whoami" -Headers @{ authorization = "Bearer $token" } -TimeoutSec 60
if (-not $who.googleConnected) {
    throw "Google is not connected for '$($who.username)'. Open the release server's /cloud page and press 'Connect Google account', then run this again."
}

$published = @()
foreach ($f in $files) {
    $path = Join-Path $out $f.To
    $size = (Get-Item $path).Length
    $sha = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant()

    Write-Host "Uploading $($f.To) ($size bytes)"
    $session = Invoke-ProdCloud '/api/apps/upload-session' @{ app = $Slug; version = $version; name = $f.To; size = $size } $token

    # Raw bytes straight to Google. curl sets content-length from the file.
    $answer = & curl.exe --silent --show-error --fail-with-body --ssl-revoke-best-effort --ssl-no-revoke `
        --max-time 900 -X PUT --upload-file $path -H "content-length: $size" $session.uploadUrl
    if ($LASTEXITCODE -ne 0) { throw "upload of $($f.To) to Google failed: $answer" }
    $id = ($answer | Out-String | ConvertFrom-Json).id
    if (-not $id) { throw "Google did not return a file id for $($f.To)" }

    $published += @{ id = $id; name = $f.To; size = $size; sha256 = $sha }
}

Write-Host 'Publishing the release'
$result = Invoke-ProdCloud '/api/apps/release' @{ app = $Slug; version = $version; files = $published } $token
if (-not $result.ok) { throw "release was not accepted: $($result | ConvertTo-Json -Compress)" }

# Read it back the way the app does. The feed is cached at the edge, so a
# read straight after publishing can still show the previous version; ask
# with a cache-busting query for up to two minutes.
$latest = $null
for ($i = 0; $i -lt 12; $i++) {
    $latest = Invoke-RestMethod "$Base/api/apps/get/$($who.username)/$Slug/latest?t=$([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())" -TimeoutSec 60
    if ($latest.version -eq $version) { break }
    Start-Sleep -Seconds 10
}
Write-Host "Published $Slug $($latest.version):"
$latest.files | ForEach-Object { Write-Host ("  {0}  {1} bytes  {2}" -f $_.name, $_.size, $_.sha256) }
if ($latest.version -ne $version) { throw "feed reports $($latest.version), expected $version" }
