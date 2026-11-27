# Packages a release build of Combinet for Windows:
#   out/Combinet-vX.Y.Z-setup-x64.exe     installer (Program Files, Start menu, uninstaller)
#   out/Combinet-vX.Y.Z-portable-x64.exe  single file, wintun.dll built in
#   out/combinet-cli-vX.Y.Z-windows-x64.exe
#
# Code signing is optional: set SIGN_PFX_BASE64 and SIGN_PFX_PASSWORD (a
# code-signing certificate as base64 PFX) and every exe is signed with a
# timestamp before the installer is built, then the installer itself.
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$OutDir = "out"
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$release = "target/release"
$stage = Join-Path $root "target/stage"
New-Item -ItemType Directory -Force $OutDir, $stage | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

Copy-Item "$release/Combinet.exe" "$stage/Combinet.exe" -Force
Copy-Item "assets/wintun/wintun.dll" "$stage/wintun.dll" -Force
Copy-Item "assets/wintun/LICENSE.txt" "$stage/wintun-LICENSE.txt" -Force

function Get-SignTool {
    $tool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending | Select-Object -First 1
    if (-not $tool) { throw "signtool.exe not found (Windows SDK)" }
    $tool.FullName
}

$sign = [bool]$env:SIGN_PFX_BASE64
if ($sign) {
    $pfx = Join-Path ([IO.Path]::GetTempPath()) "combinet-sign.pfx"
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:SIGN_PFX_BASE64))
    $signtool = Get-SignTool
}
function Sign-File([string]$path) {
    if (-not $sign) { return }
    & $signtool sign /f $pfx /p $env:SIGN_PFX_PASSWORD /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /d Combinet $path
    if ($LASTEXITCODE -ne 0) { throw "signing $path failed" }
}

Sign-File "$stage/Combinet.exe"
Copy-Item "$stage/Combinet.exe" "$OutDir/Combinet-v$Version-portable-x64.exe" -Force
Copy-Item "$release/combinet-cli.exe" "$OutDir/combinet-cli-v$Version-windows-x64.exe" -Force
Sign-File "$OutDir/combinet-cli-v$Version-windows-x64.exe"

$iscc = @(
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) {
    choco install innosetup -y --no-progress | Out-Null
    $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
}
$numeric = ($Version -split '-')[0]
& $iscc /Q "/DAppVersion=$Version" "/DNumericVersion=$numeric" "/DStageDir=$stage" "/DOutDir=$OutDir" "deploy/windows/combinet.iss"
if ($LASTEXITCODE -ne 0) { throw "installer build failed" }
Sign-File "$OutDir/Combinet-v$Version-setup-x64.exe"

if ($sign) { Remove-Item $pfx -Force }
Get-ChildItem $OutDir | Format-Table Name, @{n = "MB"; e = { [math]::Round($_.Length / 1MB, 1) } }
