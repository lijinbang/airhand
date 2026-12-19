# Windows 原生便携包 / NSIS 打包准备脚本（脱离 Node.js 与 tauri-cli）
param(
    [Parameter(Mandatory=$true)][string]$Version,
    [Parameter(Mandatory=$true)][string]$BinaryPath,
    [Parameter(Mandatory=$true)][string]$OutDir
)

$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$stage = Join-Path $OutDir "stage-win-x64"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null

Copy-Item -Path $BinaryPath -Destination (Join-Path $stage "airhand.exe") -Force
foreach ($script in @("install-airhand.ps1", "uninstall-airhand.ps1", "Install-Airhand.cmd")) {
    $src = Join-Path $PSScriptRoot $script
    if (Test-Path $src) {
        Copy-Item -Path $src -Destination (Join-Path $stage $script) -Force
    }
}

$repoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..\..")
$vddDir = Join-Path $repoRoot "client\src-tauri\windows\vdd"
if (Test-Path $vddDir) {
    Copy-Item -Path $vddDir -Destination (Join-Path $stage "vdd") -Recurse -Force
}

$zipPath = Join-Path $OutDir "Airhand_${Version}_windows-x64-portable.zip"
if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zipPath
Write-Host "Built portable zip: $zipPath"
