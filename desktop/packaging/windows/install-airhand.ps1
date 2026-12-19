# Airhand Windows 管理员安装脚本：
# 1. 自动提权至管理员运行；
# 2. 安装到 C:\Program Files\Airhand（保留已有 config.toml）；
# 3. 创建桌面与开始菜单快捷方式（exe 已内嵌 requireAdministrator，双击自动管理员运行）；
# 4. 通过任务计划程序注册高权限（/RL HIGHEST）登录自启，开机自动以管理员身份静默驻留托盘（无 UAC 弹窗）。
param(
    [string]$SourceExe = "",
    [string]$InstallDir = "$env:ProgramFiles\Airhand",
    [switch]$NoLaunch
)

$ErrorActionPreference = "Stop"

# 若当前不是管理员，自动弹 UAC 提权重启本脚本
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $argsList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"")
    if ($SourceExe) { $argsList += @("-SourceExe", "`"$SourceExe`"") }
    if ($InstallDir) { $argsList += @("-InstallDir", "`"$InstallDir`"") }
    if ($NoLaunch) { $argsList += "-NoLaunch" }
    Start-Process powershell.exe -Verb RunAs -ArgumentList $argsList
    exit 0
}

if (-not $SourceExe) {
    $candidates = @(
        (Join-Path $PSScriptRoot "airhand.exe"),
        (Join-Path $PSScriptRoot "airhand-gui.exe"),
        (Join-Path $PSScriptRoot "..\..\target\release\airhand-gui.exe")
    )
    $SourceExe = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $SourceExe -or -not (Test-Path $SourceExe)) {
    throw "未找到 airhand-gui.exe / airhand.exe，请先编译或传入 -SourceExe 路径。"
}

Write-Host "正在停止旧版 Airhand 进程..."
Stop-Process -Name "airhand-gui" -Force -ErrorAction SilentlyContinue
Stop-Process -Name "airhand" -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$TargetExe = Join-Path $InstallDir "airhand.exe"
Copy-Item -Path $SourceExe -Destination $TargetExe -Force

# 若源目录旁边有 config.toml 且目标目录尚未存在，则一并迁移
$SourceCfg = Join-Path (Split-Path -Parent $SourceExe) "config.toml"
$TargetCfg = Join-Path $InstallDir "config.toml"
if ((Test-Path $SourceCfg) -and -not (Test-Path $TargetCfg)) {
    Copy-Item -Path $SourceCfg -Destination $TargetCfg -Force
}

# 复制卸载脚本到安装目录
$UninstallSrc = Join-Path $PSScriptRoot "uninstall-airhand.ps1"
if (Test-Path $UninstallSrc) {
    Copy-Item -Path $UninstallSrc -Destination (Join-Path $InstallDir "uninstall-airhand.ps1") -Force
}

# 创建桌面与开始菜单快捷方式
$WshShell = New-Object -ComObject WScript.Shell
$DesktopLnk = Join-Path ([Environment]::GetFolderPath("CommonDesktopDirectory")) "Airhand.lnk"
$StartMenuDir = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs\Airhand"
New-Item -ItemType Directory -Force -Path $StartMenuDir | Out-Null
$StartLnk = Join-Path $StartMenuDir "Airhand.lnk"

foreach ($lnkPath in @($DesktopLnk, $StartLnk)) {
    $sc = $WshShell.CreateShortcut($lnkPath)
    $sc.TargetPath = $TargetExe
    $sc.WorkingDirectory = $InstallDir
    $sc.Description = "Airhand Remote Desktop (Administrator)"
    $sc.Save()
}

# 注册高权限登录自启任务（开机登录后自动以最高管理员权限静默驻留托盘，无需每次点 UAC）
$TaskName = "AirhandAutoStart"
$TaskCmd = "`"$TargetExe`" --background"
schtasks.exe /Create /TN $TaskName /SC ONLOGON /RL HIGHEST /F /TR $TaskCmd | Out-Null

# 添加 Windows 防火墙放行规则
netsh.exe advfirewall firewall delete rule name="Airhand" program="$TargetExe" 2>$null | Out-Null
netsh.exe advfirewall firewall add rule name="Airhand" dir=in action=allow program="$TargetExe" enable=yes | Out-Null

Write-Host "安装完成：$TargetExe"
Write-Host "已创建桌面图标（点击自动管理员运行）与开机管理员自启计划任务（$TaskName）。"

if (-not $NoLaunch) {
    Start-Process -FilePath $TargetExe -WorkingDirectory $InstallDir
}
