# Downloads the official signed wintun.dll (amd64) into assets/wintun/ so the
# build embeds it. Wintun is by the WireGuard project and may be redistributed
# unmodified: https://www.wintun.net/
param(
    [string]$Url = "https://www.wintun.net/builds/wintun-0.14.1.zip",
    [string]$Sha256 = "07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51"
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dest = Join-Path $root "assets/wintun"
$zip = Join-Path ([IO.Path]::GetTempPath()) "wintun.zip"
$tmp = Join-Path ([IO.Path]::GetTempPath()) "wintun-extract"

Invoke-WebRequest -Uri $Url -OutFile $zip -UseBasicParsing
$hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
if ($hash -ne $Sha256.ToLower()) { throw "wintun zip checksum mismatch: $hash" }

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Expand-Archive -Path $zip -DestinationPath $tmp
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item (Join-Path $tmp "wintun/bin/amd64/wintun.dll") (Join-Path $dest "wintun.dll") -Force
Copy-Item (Join-Path $tmp "wintun/LICENSE.txt") (Join-Path $dest "LICENSE.txt") -Force
Write-Host "wintun.dll -> $dest"
