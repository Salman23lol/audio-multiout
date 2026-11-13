<#
.SYNOPSIS
  Build and publish Audio Chill add-ons, and the add-on catalog, to the release server.

.DESCRIPTION
  Each add-on is published as its own the release server app, chill-addon-<id>, with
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
    $f = Join-Path $Root '.env'
    if (Test-Path $f) { foreach ($l in Get-Content $f) { if ($l -match '^\s*PROD_CLOUD_TOKEN\s*=\s*(.+?)\s*$') { return $Matches[1].Trim('"', "'") } } }
    throw 'PROD_CLOUD_TOKEN is not set (environment variable or .env).'
}
function Post([string]$Path, $Body, [string]$Token) {
    $json = $Body | ConvertTo-Json -Depth 6 -Compress
    try { return Invoke-RestMethod -Method Post -Uri "$Base$Path" -ContentType 'application/json' -TimeoutSec 60 -Headers @{ authorization = "Bearer $Token" } -Body ([Text.Encoding]::UTF8.GetBytes($json)) }
    catch { throw "the release server $Path failed ($($_.Exception.Response.StatusCode.value__)): $($_.ErrorDetails.Message)" }
}
function Publish([string]$App, [string]$Version, [string[]]$Paths, [string]$Token) {
    $files = @()
    foreach ($p in $Paths) {
        $name = Split-Path $p -Leaf; $size = (Get-Item $p).Length
        $sha = (Get-FileHash -Algorithm SHA256 $p).Hash.ToLowerInvariant()
        Write-Host "  ${App}: uploading $name ($size bytes)"
        $s = Post '/api/apps/upload-session' @{ app = $App; version = $Version; name = $name; size = $size } $Token
        $ans = & curl.exe --silent --show-error --fail-with-body --ssl-revoke-best-effort --ssl-no-revoke --max-time 900 -X PUT --upload-file $p -H "content-length: $size" $s.uploadUrl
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
if (-not $who.googleConnected) { throw "Google is not connected. Open the release server's /cloud page and press 'Connect Google account'." }

$catalog = Get-Content (Join-Path $Root 'addons/catalog.json') -Raw | ConvertFrom-Json
$out = Join-Path $Root 'target/addons'
New-Item -ItemType Directory -Force $out | Out-Null

if (-not $CatalogOnly) {
    if (-not $SkipBuild) {
        $all = @($catalog.addons | % { $_.id } | ? { -not $Only -or $Only -contains $_ })
        # Add-ons whose addon.json says "prebuilt" are not Rust crates here (KeyForge is C++, built in
        # its own repo by its own build.bat); everything else is built as before.
        $prebuilt = @($all | ? { (Get-Content (Join-Path $Root "addons/$_/addon.json") -Raw | ConvertFrom-Json).prebuilt })
        $ids = @($all | ? { $prebuilt -notcontains $_ })
        if ($ids.Count) {
            Push-Location (Join-Path $Root 'gui/web'); try { $env:ONLY = ($ids -join ','); npm run build:addons; if ($LASTEXITCODE) { throw 'add-on UI build failed' } } finally { Pop-Location; Remove-Item Env:ONLY -EA 0 }
            $pk = @($ids | % { '-p'; "chill-addon-$_" })
            Push-Location $Root; try { cargo build --release @pk; if ($LASTEXITCODE) { throw 'add-on build failed' } } finally { Pop-Location }
        }
        foreach ($id in $prebuilt) {
            $m = Get-Content (Join-Path $Root "addons/$id/addon.json") -Raw | ConvertFrom-Json
            Write-Host "  ${id}: building $($m.source) with build.bat"
            Push-Location $m.source; try { & cmd /c build.bat 2>&1 | Select-Object -Last 3 | Out-Host; if ($LASTEXITCODE) { throw "$id build failed" } } finally { Pop-Location }
        }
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
        if ($m.prebuilt) {
            # KeyForge: its exe and driver files from its own bin\, its page and the two UI fonts.
            $bin = Join-Path $m.source 'bin'
            Copy-Item (Join-Path $bin $m.exe) $stage
            foreach ($f in 'interception.dll', 'install-interception.exe') { if (Test-Path (Join-Path $bin $f)) { Copy-Item (Join-Path $bin $f) $stage } }
            New-Item -ItemType Directory -Force (Join-Path $stage 'ui') | Out-Null
            Copy-Item (Join-Path $m.source 'ui/index.html') (Join-Path $stage 'ui/index.html')
            Copy-Item -Recurse (Join-Path $m.source 'ui/fonts') (Join-Path $stage 'ui/fonts')
        } else {
            Copy-Item (Join-Path $Root "target/release/$($m.exe)") $stage
            Copy-Item -Recurse (Join-Path $src 'ui') (Join-Path $stage 'ui')
        }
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
