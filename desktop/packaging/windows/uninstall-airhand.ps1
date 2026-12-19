# Airhand Windows 卸载脚本（自动提权）
param(
    [string]$InstallDir = "$env:ProgramFiles\Airhand",
    [switch]$RemoveConfig
)

$ErrorActionPreference = "Stop"

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $argsList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"", "-InstallDir", "`"$InstallDir`"")
    if ($RemoveConfig) { $argsList += "-RemoveConfig" }
    Start-Process powershell.exe -Verb RunAs -ArgumentList $argsList
    exit 0
}

Stop-Process -Name "airhand-gui" -Force -ErrorAction SilentlyContinue
Stop-Process -Name "airhand" -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 400

schtasks.exe /Delete /TN "AirhandAutoStart" /F 2>$null | Out-Null
$TargetExe = Join-Path $InstallDir "airhand.exe"
netsh.exe advfirewall firewall delete rule name="Airhand" program="$TargetExe" 2>$null | Out-Null

$DesktopLnk = Join-Path ([Environment]::GetFolderPath("CommonDesktopDirectory")) "Airhand.lnk"
if (Test-Path $DesktopLnk) { Remove-Item $DesktopLnk -Force }
$StartMenuDir = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs\Airhand"
if (Test-Path $StartMenuDir) { Remove-Item $StartMenuDir -Recurse -Force }

if (Test-Path $TargetExe) { Remove-Item $TargetExe -Force }
if ($RemoveConfig -and (Test-Path $InstallDir)) {
    Remove-Item $InstallDir -Recurse -Force
}

Write-Host "Airhand 已卸载。"
