Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"
Name "Chro"
OutFile "${OUTPUT}"
InstallDir "$PROGRAMFILES64\Chro"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
Icon "${ICON}"
UninstallIcon "${ICON}"
VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Chro contributors"
VIAddVersionKey /LANG=1033 "ProductName" "Chro"
VIAddVersionKey /LANG=1033 "FileDescription" "Chro Installer"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chro"
!define BROWSER_KEY "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Japanese"
LangString UpgradeFailed ${LANG_ENGLISH} "The previous installation could not be removed. Close Chro and try again."
LangString UpgradeFailed ${LANG_JAPANESE} "以前のバージョンを削除できませんでした。Chroを終了してから、もう一度お試しください。"
LangString BrowserFailed ${LANG_ENGLISH} "The browser runtime could not be installed. Connect to the Internet and try again."
LangString BrowserFailed ${LANG_JAPANESE} "ブラウザーの実行環境をインストールできませんでした。インターネット接続を確認して、もう一度お試しください。"
!ifdef SIGN_SCRIPT
!uninstfinalize 'pwsh -NoProfile -NonInteractive -File "${SIGN_SCRIPT}" "%1"' = 0
!endif

Function .onInit
  SetRegView 64
  SetShellVarContext all
  ReadRegStr $0 HKLM "${UNINSTALL_KEY}" "InstallLocation"
  ${If} $0 == ""
    SetRegView 32
    ReadRegStr $0 HKLM "${UNINSTALL_KEY}" "InstallLocation"
    SetRegView 64
  ${EndIf}
  ${If} $0 != ""
    StrCpy $1 $0 1
    ${If} $1 == '$\"'
      StrCpy $0 $0 -1 1
    ${EndIf}
    StrCpy $INSTDIR $0
  ${EndIf}
FunctionEnd

Section "Chro"
  ; Retain the established uninstall key and installation directory.
  ReadRegStr $0 HKLM "${UNINSTALL_KEY}" "UninstallString"
  ${If} $0 == ""
    SetRegView 32
    ReadRegStr $0 HKLM "${UNINSTALL_KEY}" "UninstallString"
    SetRegView 64
  ${EndIf}
  ${If} $0 != ""
    ExecWait '$0 /S _?=$INSTDIR' $1
    ${If} $1 != 0
      MessageBox MB_ICONSTOP "$(UpgradeFailed)"
      Abort
    ${EndIf}
  ${EndIf}

  ; Bootstrap the evergreen browser runtime only when it is missing.
  SetRegView 32
  ReadRegStr $0 HKLM "${BROWSER_KEY}" "pv"
  ${If} $0 == ""
    ReadRegStr $0 HKCU "${BROWSER_KEY}" "pv"
  ${EndIf}
  SetRegView 64
  ${If} $0 == ""
    InitPluginsDir
    File /oname=$PLUGINSDIR\install-browser-runtime.ps1 "${BROWSER_SCRIPT}"
    nsExec::ExecToStack 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\install-browser-runtime.ps1"'
    Pop $0
    Pop $1
    ${If} $0 != 0
      MessageBox MB_ICONSTOP "$(BrowserFailed)"
      Abort
    ${EndIf}
  ${EndIf}

  SetOutPath "$INSTDIR"
  File "${PAYLOAD}\chro-gpui.exe"
  File "${PAYLOAD}\chro.exe"
  File "${PAYLOAD}\LICENSE.md"
  File "${PAYLOAD}\THIRD_PARTY_NOTICES.md"
  File /oname=chro.ico "${ICON}"
  ; The browser client bundle; replaced whole so no file of an older release survives.
  RMDir /r "$INSTDIR\web"
  SetOutPath "$INSTDIR\web"
  File /r "${PAYLOAD}\web\*.*"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateDirectory "$SMPROGRAMS\Chro"
  CreateShortcut "$SMPROGRAMS\Chro\Chro.lnk" "$INSTDIR\chro-gpui.exe" "" "$INSTDIR\chro.ico"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayName" "Chro"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "Publisher" "Chro"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\chro-gpui.exe"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "UninstallString" '$\"$INSTDIR\uninstall.exe$\"'
  WriteRegStr HKLM "${UNINSTALL_KEY}" "QuietUninstallString" '$\"$INSTDIR\uninstall.exe$\" /S'
  WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegStr HKLM "Software\Classes\chro" "" "URL:Chro Protocol"
  WriteRegStr HKLM "Software\Classes\chro" "URL Protocol" ""
  WriteRegStr HKLM "Software\Classes\chro\DefaultIcon" "" "$INSTDIR\chro-gpui.exe,0"
  WriteRegStr HKLM "Software\Classes\chro\shell\open\command" "" '$\"$INSTDIR\chro-gpui.exe$\" $\"%1$\"'
  WriteRegStr HKLM "Software\Classes\AppUserModelId\com.chro-ai.desktop" "DisplayName" "Chro"
  WriteRegStr HKLM "Software\Classes\AppUserModelId\com.chro-ai.desktop" "IconUri" "$INSTDIR\chro.ico"
SectionEnd

Section "Uninstall"
  SetRegView 64
  SetShellVarContext all
  Delete "$INSTDIR\chro-gpui.exe"
  Delete "$INSTDIR\chro.exe"
  Delete "$INSTDIR\LICENSE.md"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.md"
  Delete "$INSTDIR\chro.ico"
  RMDir /r "$INSTDIR\web"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Chro\Chro.lnk"
  RMDir "$SMPROGRAMS\Chro"
  DeleteRegKey HKLM "${UNINSTALL_KEY}"
  DeleteRegKey HKLM "Software\Classes\chro"
  DeleteRegKey HKLM "Software\Classes\AppUserModelId\com.chro-ai.desktop"
SectionEnd
