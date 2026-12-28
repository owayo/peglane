Unicode true
!include "MUI2.nsh"
!include "WordFunc.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!include "nsDialogs.nsh"

!define PBS_MARQUEE 0x08

!define APP "Peglane"
!define ID "com.owayo.peglane"
!define MUI_ICON "..\crates\desktop\assets\peglane.ico"
!define MUI_UNICON "${MUI_ICON}"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\${ID}"
!define AUMID "Software\Classes\AppUserModelId\${ID}"

Name "${APP}"
Caption "${APP} v${VERSION}"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\${APP}"
RequestExecutionLevel user
SetCompressor /SOLID lzma
AllowSkipFiles off
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "FileDescription" "Peglane Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Peglane contributors"

!define MUI_WELCOMEPAGE_TEXT "$(UpgradeNotice)"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\peglane-desktop.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Japanese"

LangString UpgradeNotice ${LANG_ENGLISH} "Save your work before continuing. Setup will close this installation of Peglane, including the tray, daemon, CLI and MCP sessions. Reconnect MCP after the update."
LangString UpgradeNotice ${LANG_JAPANESE} "先に編集中の内容を保存してください。更新先の Peglane 本体、トレイ、デーモン、CLI、MCP セッションを自動終了します。更新後に MCP を再接続してください。"
LangString Failed ${LANG_ENGLISH} "Could not update Peglane. Check the details for running processes, task or PATH errors. Close Peglane and its MCP sessions before uninstalling."
LangString Failed ${LANG_JAPANESE} "Peglane の変更に失敗しました。実行中のプロセス、タスク、PATH のエラーを詳細画面で確認してください。削除前には Peglane と MCP セッションを終了してください。"
LangString WaitingForDaemon ${LANG_ENGLISH} "Waiting for the Peglane daemon to start..."
LangString WaitingForDaemon ${LANG_JAPANESE} "Peglane デーモンの起動を待っています…"
LangString DaemonFailed ${LANG_ENGLISH} "The files were installed, but Setup could not connect to the installed Peglane daemon. Check the details and the Peglane Daemon task in Task Scheduler."
LangString DaemonFailed ${LANG_JAPANESE} "ファイルをインストールしましたが、インストール先のデーモンに接続できませんでした。詳細画面とタスク スケジューラの Peglane Daemon タスクを確認してください。"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "Peglane requires 64-bit Windows." /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  ReadRegStr $0 HKCU "${UNINSTALL}" "DisplayVersion"
  ${If} $0 != ""
    ${VersionCompare} "$0" "${VERSION}" $1
    ${If} $1 == 1
      MessageBox MB_OK|MB_ICONSTOP "A newer version of Peglane is installed." /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
FunctionEnd

!macro UserIntegration action
  InitPluginsDir
  File /oname=$PLUGINSDIR\processes.ps1 "processes.ps1"
  File /oname=$PLUGINSDIR\session.ps1 "session.ps1"
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "$PLUGINSDIR\session.ps1" "${action}" "$INSTDIR"'
  Pop $0
  ${If} $0 != 0
    MessageBox MB_OK|MB_ICONSTOP "$(Failed)" /SD IDOK
    Abort
  ${EndIf}
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=3000
!macroend

Section "Install"
  !insertmacro UserIntegration prepare
  SetOutPath "$INSTDIR"
  File "${BIN}\peglane.exe"
  File "${BIN}\peglane-desktop.exe"
  File "${BIN}\peglane-launcher.exe"
  File "..\LICENSE"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Peglane.lnk" "$INSTDIR\peglane-desktop.exe"
  WriteRegStr HKCU "${AUMID}" "DisplayName" "Peglane"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "Peglane"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" "$INSTDIR\peglane-desktop.exe"
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
  !insertmacro UserIntegration register
  ; The previous logon task no longer needs its PowerShell wrapper.
  Delete "$INSTDIR\daemon.ps1"

  ; Starting the task can return well before the daemon opens its pipe.
  DetailPrint "$(WaitingForDaemon)"
  ${IfNot} ${Silent}
    ${NSD_AddStyle} $mui.InstFilesPage.ProgressBar ${PBS_MARQUEE}
    SendMessage $mui.InstFilesPage.ProgressBar ${PBM_SETMARQUEE} 1 0
  ${EndIf}
  nsExec::ExecToLog '"$INSTDIR\peglane.exe" check-daemon --wait'
  Pop $0
  ${IfNot} ${Silent}
    SendMessage $mui.InstFilesPage.ProgressBar ${PBM_SETMARQUEE} 0 0
    ${NSD_RemoveStyle} $mui.InstFilesPage.ProgressBar ${PBS_MARQUEE}
  ${EndIf}
  ${If} $0 != 0
    MessageBox MB_OK|MB_ICONSTOP "$(DaemonFailed)" /SD IDOK
    Abort
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetRegView 64
  !insertmacro UserIntegration unregister
  Delete "$INSTDIR\peglane.exe"
  Delete "$INSTDIR\peglane-desktop.exe"
  Delete "$INSTDIR\peglane-launcher.exe"
  Delete "$INSTDIR\daemon.ps1"
  Delete "$INSTDIR\LICENSE"
  Delete "$SMPROGRAMS\Peglane.lnk"
  DeleteRegKey HKCU "${AUMID}"
  DeleteRegKey HKCU "${UNINSTALL}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd
