; Airhand 原生桌面客户端 Windows 标准图形化安装包（NSIS MUI2 + Unicode + LZMA）
; 特性：
; - RequestExecutionLevel admin：双击安装包自动触发 Windows 标准 UAC 管理员授权
; - 默认安装至 C:\Program Files\Airhand（保留升级前已有 config.toml）
; - airhand.exe 已内嵌 requireAdministrator 清单，点击桌面快捷方式自动管理员运行
; - 通过 Windows 任务计划程序 (/RL HIGHEST /SC ONLOGON) 实现开机管理员静默自启
; - 注册 Windows 标准「设置 -> 应用 / 控制面板」卸载项与 Uninstall.exe

Unicode true
SetCompressor /SOLID lzma

!ifndef VERSION
  !define VERSION "0.5.1"
!endif
!ifndef BINARY_PATH
  !error "Missing -DBINARY_PATH=<path to airhand-gui.exe>"
!endif
!ifndef ICON_PATH
  !define ICON_PATH "..\..\..\client\src-tauri\icons\icon.ico"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\..\..\dist\Airhand_${VERSION}_windows-x64-setup.exe"
!endif

!define APP_NAME "Airhand"
!define APP_PUBLISHER "Airhand"
!define APP_EXE "airhand.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Airhand"
!define TASK_NAME "AirhandAutoStart"

Name "${APP_NAME} ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$PROGRAMFILES64\${APP_NAME}"
InstallDirRegKey HKLM "${UNINST_KEY}" "InstallLocation"
RequestExecutionLevel admin
ShowInstDetails show
ShowUninstDetails show

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!define MUI_ICON "${ICON_PATH}"
!define MUI_UNICON "${ICON_PATH}"
!define MUI_ABORTWARNING

; 完成页默认勾选「立即启动 Airhand」
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "$(FinishRunText)"

; 安装向导页面
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

; 卸载向导页面
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

; 多语言支持（简体中文优先 + 英文）
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

LangString FinishRunText ${LANG_SIMPCHINESE} "立即以管理员身份启动 ${APP_NAME}"
LangString FinishRunText ${LANG_ENGLISH} "Launch ${APP_NAME} as Administrator now"
LangString AskDeleteConfig ${LANG_SIMPCHINESE} "是否同时删除配置文件（config.toml，包含中转服务器、控制码与已保存设备）？"
LangString AskDeleteConfig ${LANG_ENGLISH} "Also remove config.toml (relay server, control code, and saved devices)?"
LangString StoppingOld ${LANG_SIMPCHINESE} "正在停止已运行的 Airhand 进程..."
LangString StoppingOld ${LANG_ENGLISH} "Stopping running Airhand processes..."
LangString CreatingTask ${LANG_SIMPCHINESE} "正在注册开机管理员自启任务与防火墙规则..."
LangString CreatingTask ${LANG_ENGLISH} "Registering elevated logon startup task and firewall rule..."

Section "MainSection" SEC_MAIN
  SetShellVarContext all
  SetOutPath "$INSTDIR"

  ; 停止正在运行的旧版进程，避免文件被占用
  DetailPrint "$(StoppingOld)"
  nsExec::ExecToLog 'taskkill /F /IM airhand.exe /T'
  Pop $0
  nsExec::ExecToLog 'taskkill /F /IM airhand-gui.exe /T'
  Pop $0
  Sleep 500

  ; 写入主程序与图标（升级时不会覆盖已有 config.toml）
  File "/oname=${APP_EXE}" "${BINARY_PATH}"
  File "/oname=airhand.ico" "${ICON_PATH}"

  ; 可选：打包虚拟显示器驱动目录（若存在）
  !ifdef VDD_DIR
    SetOutPath "$INSTDIR\vdd"
    File /r "${VDD_DIR}\*.*"
    SetOutPath "$INSTDIR"
  !endif

  ; 生成标准卸载程序
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; 创建桌面快捷方式与开始菜单快捷方式（目标 exe 已内嵌 requireAdministrator）
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\airhand.ico" 0
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\airhand.ico" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\卸载 ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\airhand.ico" 0

  ; 注册高权限开机登录自启任务（开机后静默以管理员身份驻留托盘，无需每次点 UAC）
  DetailPrint "$(CreatingTask)"
  nsExec::ExecToLog 'schtasks.exe /Create /TN "${TASK_NAME}" /SC ONLOGON /RL HIGHEST /F /TR "\"$INSTDIR\${APP_EXE}\" --background"'
  Pop $0

  ; 配置 Windows 防火墙入站放行规则
  nsExec::ExecToLog 'netsh.exe advfirewall firewall delete rule name="${APP_NAME}" program="$INSTDIR\${APP_EXE}"'
  Pop $0
  nsExec::ExecToLog 'netsh.exe advfirewall firewall add rule name="${APP_NAME}" dir=in action=allow program="$INSTDIR\${APP_EXE}" enable=yes'
  Pop $0

  ; 写入标准 Windows 卸载注册表项（控制面板 / 设置 -> 应用）
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\airhand.ico"
  WriteRegStr HKLM "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKLM "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoRepair" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "Uninstall"
  SetShellVarContext all

  ; 停止进程
  nsExec::ExecToLog 'taskkill /F /IM airhand.exe /T'
  Pop $0
  nsExec::ExecToLog 'taskkill /F /IM airhand-gui.exe /T'
  Pop $0
  Sleep 400

  ; 删除高权限开机自启计划任务与防火墙规则
  nsExec::ExecToLog 'schtasks.exe /Delete /TN "${TASK_NAME}" /F'
  Pop $0
  nsExec::ExecToLog 'netsh.exe advfirewall firewall delete rule name="${APP_NAME}" program="$INSTDIR\${APP_EXE}"'
  Pop $0

  ; 删除快捷方式
  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\卸载 ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  ; 删除程序与驱动文件
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\airhand.ico"
  Delete "$INSTDIR\airhand.log"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\vdd"

  ; 交互卸载时询问是否删除配置文件
  ${IfNot} ${Silent}
    IfFileExists "$INSTDIR\config.toml" 0 skip_cfg
      MessageBox MB_YESNO|MB_ICONQUESTION "$(AskDeleteConfig)" IDNO skip_cfg
      Delete "$INSTDIR\config.toml"
      Delete "$INSTDIR\config.toml.tmp"
    skip_cfg:
  ${EndIf}

  RMDir "$INSTDIR"
  DeleteRegKey HKLM "${UNINST_KEY}"
SectionEnd
