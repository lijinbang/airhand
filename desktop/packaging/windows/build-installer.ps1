# 编译生成 Airhand Windows 标准图形化安装包（Airhand_<VERSION>_windows-x64-setup.exe）
param(
    [string]$Version = "0.5.1",
    [string]$BinaryPath = "",
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..")).Path
if (-not $BinaryPath) {
    $candidates = @(
        (Join-Path $repoRoot "desktop\target\release\airhand-gui.exe")
    )
    $depsLatest = Get-ChildItem (Join-Path $repoRoot "desktop\target\release\deps\airhand_gui-*.exe") -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($depsLatest) {
        $BinaryPath = $depsLatest.FullName
    } elseif (Test-Path $candidates[0]) {
        $BinaryPath = $candidates[0]
    }
}
if (-not $BinaryPath -or -not (Test-Path $BinaryPath)) {
    throw "未找到 release 版 airhand-gui.exe，请先执行 cargo build --manifest-path desktop/Cargo.toml -p airhand-gui --release"
}
$BinaryPath = (Resolve-Path $BinaryPath).Path

# 查找 makensis.exe
$makensis = $null
$cmd = Get-Command makensis.exe -ErrorAction SilentlyContinue
if ($cmd) {
    $makensis = $cmd.Source
} else {
    $searchRoots = @(
        (Join-Path $env:LOCALAPPDATA "tauri\NSIS"),
        "C:\Program Files (x86)\NSIS",
        "C:\Program Files\NSIS"
    )
    foreach ($root in $searchRoots) {
        if (Test-Path $root) {
            $hit = Get-ChildItem -Path $root -Filter "makensis.exe" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($hit) {
                $makensis = $hit.FullName
                break
            }
        }
    }
}
if (-not $makensis) {
    $nsisDir = Join-Path $env:LOCALAPPDATA "tauri\NSIS"
    Write-Host "makensis.exe not found; downloading portable NSIS to $nsisDir ..."
    New-Item -ItemType Directory -Force -Path $nsisDir | Out-Null
    $zip = Join-Path $env:TEMP "nsis-3.zip"
    Invoke-WebRequest -Uri "https://github.com/tauri-apps/binary-releases/releases/download/nsis-3/nsis-3.zip" -OutFile $zip -UseBasicParsing
    Expand-Archive -Path $zip -DestinationPath $nsisDir -Force
    Remove-Item $zip -Force -ErrorAction SilentlyContinue
    $hit = Get-ChildItem -Path $nsisDir -Filter "makensis.exe" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($hit) {
        $makensis = $hit.FullName
    }
}
if (-not $makensis) {
    throw "未找到 makensis.exe，且自动下载便携版 NSIS 失败。"
}

$outAbs = Join-Path $repoRoot $OutDir
New-Item -ItemType Directory -Force -Path $outAbs | Out-Null
$outFile = Join-Path $outAbs "Airhand_${Version}_windows-x64-setup.exe"
$iconPath = Join-Path $repoRoot "client\src-tauri\icons\icon.ico"
$nsiFile = Join-Path $PSScriptRoot "installer.nsi"
$vddDir = Join-Path $repoRoot "client\src-tauri\windows\vdd"

$argsList = @(
    "/INPUTCHARSET", "UTF8",
    "/DVERSION=$Version",
    "/DBINARY_PATH=$BinaryPath",
    "/DICON_PATH=$iconPath",
    "/DOUT_FILE=$outFile"
)
if (Test-Path $vddDir) {
    $argsList += "/DVDD_DIR=$vddDir"
}
$argsList += $nsiFile

Write-Host "Using makensis: $makensis"
Write-Host "Packaging binary: $BinaryPath"
& $makensis @argsList
if ($LASTEXITCODE -ne 0) {
    throw "makensis failed with exit code $LASTEXITCODE"
}

Get-Item $outFile | Select-Object FullName, @{N='SizeMB';E={[math]::Round($_.Length/1MB,2)}}, LastWriteTime
