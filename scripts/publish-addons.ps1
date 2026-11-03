<#
.SYNOPSIS
  Build and publish Audio Chill add-ons, and the add-on catalog, to Prod Cloud.

.DESCRIPTION
  Each add-on is published as its own Prod Cloud app, chill-addon-<id>, with
  one file: <id>-<version>.zip holding addon.json, the exe and ui/. The
  catalog (addons/catalog.json) is published as the app chill-addons.

  Same flow as release.ps1 (upload-session -> PUT to Google -> release), same
  token (PROD_CLOUD_TOKEN or .env). Bump "version" in addons/<id>/addon.json
  AND addons/<id>/Cargo.toml before publishing an add-on again.

.EXAMPLE
  ./scripts/publish-addons.ps1                 # every add-on and the catalog
  ./scripts/publish-addons.ps1 -Only keyboard  # one add-on
  ./scripts/publish-addons.ps1 -CatalogOnly
#>
[CmdletBinding()]
param([string[]]$Only, [switch]$CatalogOnly, [switch]$SkipBuild)

$ErrorActionPreference = 'Stop'
$Base = 'https://prod-cloud.vercel.app'
$Root = Split-Path -Parent $PSScriptRoot

function Get-Token {
    if ($env:PROD_CLOUD_TOKEN) { return $env:PROD_CLOUD_TOKEN }
    $f = Join-Path $Root '.env'
    if (Test-Path $f) { foreach ($l in Get-Content $f) { if ($l -match '^\s*PROD_CLOUD_TOKEN\s*=\s*(.+?)\s*$') { return $Matches[1].Trim('"', "'") } } }
    throw 'PROD_CLOUD_TOKEN is not set (environment variable or .env).'
}
function Post([string]$Path, $Body, [string]$Token) {
    $json = $Body | ConvertTo-Json -Depth 6 -Compress
    try { return Invoke-RestMethod -Method Post -Uri "$Base$Path" -ContentType 'application/json' -TimeoutSec 60 -Headers @{ authorization = "Bearer $Token" } -Body ([Text.Encoding]::UTF8.GetBytes($json)) }
    catch { throw "Prod Cloud $Path failed ($($_.Exception.Response.StatusCode.value__)): $($_.ErrorDetails.Message)" }
}
function Publish([string]$App, [string]$Version, [string[]]$Paths, [string]$Token) {
    $files = @()
    foreach ($p in $Paths) {
        $name = Split-Path $p -Leaf; $size = (Get-Item $p).Length
        $sha = (Get-FileHash -Algorithm SHA256 $p).Hash.ToLowerInvariant()
        Write-Host "  ${App}: uploading $name ($size bytes)"
        $s = Post '/api/apps/upload-session' @{ app = $App; version = $Version; name = $name; size = $size } $Token
        $ans = & curl.exe --silent --show-error --fail-with-body --ssl-revoke-best-effort --max-time 900 -X PUT --upload-file $p -H "content-length: $size" $s.uploadUrl
        if ($LASTEXITCODE -ne 0) { throw "upload of $name failed: $ans" }
        $id = ($ans | Out-String | ConvertFrom-Json).id
        if (-not $id) { throw "Google returned no id for $name" }
        $files += @{ id = $id; name = $name; size = $size; sha256 = $sha }
    }
    $r = Post '/api/apps/release' @{ app = $App; version = $Version; files = $files } $Token
    if (-not $r.ok) { throw "release of $App was not accepted" }
    Write-Host "  $App $Version published"
}

# "-Only a,b" arrives as one string when called through -File; split it.
if ($Only) { $Only = @($Only | % { $_ -split ',' } | % { $_.Trim() } | ? { $_ }) }

$token = Get-Token
$who = Invoke-RestMethod -Uri "$Base/api/apps/whoami" -Headers @{ authorization = "Bearer $token" } -TimeoutSec 60
if (-not $who.googleConnected) { throw "Google is not connected. Open $Base/cloud and press 'Connect Google account'." }

$catalog = Get-Content (Join-Path $Root 'addons/catalog.json') -Raw | ConvertFrom-Json
$out = Join-Path $Root 'target/addons'
New-Item -ItemType Directory -Force $out | Out-Null

if (-not $CatalogOnly) {
    if (-not $SkipBuild) {
        $ids = @($catalog.addons | % { $_.id } | ? { -not $Only -or $Only -contains $_ })
        Push-Location (Join-Path $Root 'gui/web'); try { $env:ONLY = ($ids -join ','); npm run build:addons; if ($LASTEXITCODE) { throw 'add-on UI build failed' } } finally { Pop-Location; Remove-Item Env:ONLY -EA 0 }
        $pk = @($ids | % { '-p'; "chill-addon-$_" })
        Push-Location $Root; try { cargo build --profile addon @pk; if ($LASTEXITCODE) { throw 'add-on build failed' } } finally { Pop-Location }
    }
    foreach ($entry in $catalog.addons) {
        $id = $entry.id
        if ($Only -and $Only -notcontains $id) { continue }
        $src = Join-Path $Root "addons/$id"
        $m = Get-Content (Join-Path $src 'addon.json') -Raw | ConvertFrom-Json
        $stage = Join-Path $out "$id-stage"
        Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
        New-Item -ItemType Directory -Force $stage | Out-Null
        Copy-Item (Join-Path $src 'addon.json') $stage
        Copy-Item (Join-Path $Root "target/addon/$($m.exe)") $stage
        Copy-Item -Recurse (Join-Path $src 'ui') (Join-Path $stage 'ui')
        $zip = Join-Path $out "$id-$($m.version).zip"
        Remove-Item -Force $zip -ErrorAction SilentlyContinue
        Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
        Publish "chill-addon-$id" $m.version @($zip) $token
    }
}

# The catalog's version is the date and time, so every publish is higher.
$cv = (Get-Date).ToUniversalTime().ToString('yyyy.M.dHHmm')
$cf = Join-Path $out 'catalog.json'
Copy-Item (Join-Path $Root 'addons/catalog.json') $cf -Force
Publish 'chill-addons' $cv @($cf) $token
