; Installs `deskstream` for the current user, without administrator rights. From the top folder:
;   makensis -DVERSION=0.1.0 -DEXE=/full/path/deskstream.exe -DVIEW=/full/path/deskstream-view.exe -DUI=/full/path/deskstream-ui.exe -DINPUT=/full/path/deskstream-input.dll -DOUT=/full/path/deskstream-setup.exe deploy/windows/installer.nsi
; Silent: setup.exe /S, and with another folder: /D=C:\folder
Unicode true
!include MUI2.nsh
!include LogicLib.nsh
!include x64.nsh

!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Deskstream"
!define RUN "Software\Microsoft\Windows\CurrentVersion\Run"

Name "Deskstream"
OutFile "${OUT}"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\Deskstream"
InstallDirRegKey HKCU "${KEY}" "InstallLocation"
SetCompressor /SOLID lzma
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Deskstream"
VIAddVersionKey "FileDescription" "Deskstream Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "MIT License"

!define MUI_ICON "deskstream.ico"
!define MUI_UNICON "deskstream.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_TITLE "Deskstream is installed"
!define MUI_FINISHPAGE_TEXT "Next, open Deskstream from the Start menu and connect this computer to your server."
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Open Deskstream now"
!define MUI_FINISHPAGE_RUN_FUNCTION open
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function open
  Exec '"$WINDIR\explorer.exe" "$SMPROGRAMS\Deskstream.lnk"'
FunctionEnd

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Deskstream needs 64-bit Windows." /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

; Windows does not let go of a program while it runs.
!macro WAIT_UNTIL_CLOSED FILE TEXT
  ${Do}
    ${IfNot} ${FileExists} "$INSTDIR\${FILE}"
      ${ExitDo}
    ${EndIf}
    ClearErrors
    FileOpen $0 "$INSTDIR\${FILE}" a
    ${IfNot} ${Errors}
      FileClose $0
      ${ExitDo}
    ${EndIf}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${TEXT}" /SD IDCANCEL IDRETRY +3
    SetErrorLevel 2
    Quit
  ${Loop}
!macroend
!macro WAIT_FOR_ALL
  !insertmacro WAIT_UNTIL_CLOSED "deskstream-ui.exe" "Deskstream is open. Close its window, quit its icon beside the clock, and try again."
  !insertmacro WAIT_UNTIL_CLOSED "deskstream.exe" "Deskstream is running. Stop sharing, close its window, and try again."
  !insertmacro WAIT_UNTIL_CLOSED "deskstream-view.exe" "A shared machine is open. Close its window, and try again."
!macroend

; NSIS cuts texts at 1024 characters, which would damage a longer PATH. PowerShell does not.
!macro PATH DO
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\path.ps1" ${DO} "$INSTDIR"'
  Pop $0
  ${If} $0 == 0
    SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
  ${Else}
    DetailPrint "PATH could not be changed ($0)."
  ${EndIf}
!macroend

Section "Deskstream" main
  SectionIn RO
  !insertmacro WAIT_FOR_ALL
  SetOutPath "$INSTDIR"
  File "/oname=deskstream.exe" "${EXE}"
  File "/oname=deskstream-view.exe" "${VIEW}"
  File "/oname=deskstream-ui.exe" "${UI}"
  ; For the service, which installs it.
  File "/oname=deskstream-input.dll" "${INPUT}"
  File "path.ps1"
  File "/oname=LICENSE.txt" "../../LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  !insertmacro PATH add

  CreateShortcut "$SMPROGRAMS\Deskstream.lnk" "$INSTDIR\deskstream-ui.exe"
  CreateShortcut "$SMPROGRAMS\Deskstream Viewer.lnk" "$INSTDIR\deskstream-view.exe"
  ; Before, this opened a terminal at every login.
  ReadRegStr $0 HKCU "${RUN}" "Deskstream"
  ${If} $0 == '"$INSTDIR\deskstream.exe" share'
    WriteRegStr HKCU "${RUN}" "Deskstream" '"$INSTDIR\deskstream-ui.exe" tray share'
  ${EndIf}

  WriteRegStr HKCU "${KEY}" "DisplayName" "Deskstream"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "Publisher" "Deskstream"
  WriteRegStr HKCU "${KEY}" "URLInfoAbout" "https://github.com/GhaziAlibi/Deskstream"
  WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\deskstream-ui.exe"
  WriteRegStr HKCU "${KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
  SectionGetSize ${main} $0
  WriteRegDWORD HKCU "${KEY}" "EstimatedSize" $0
SectionEnd

Section /o "Share this screen at login" login
  ; `deskstream` then notes it in its config, where the window can change it.
  WriteRegStr HKCU "${RUN}" "Deskstream" '"$INSTDIR\deskstream-ui.exe" tray share'
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${main} "The Deskstream window, and the deskstream and deskstream-view commands."
  !insertmacro MUI_DESCRIPTION_TEXT ${login} "Works once this computer has joined a server."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  ; It runs a copy of its own, and only an administrator can remove it.
  nsExec::Exec '"$SYSDIR\sc.exe" query Deskstream'
  Pop $0
  ${If} $0 == 0
    MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONEXCLAMATION "The Deskstream service is still on this computer, and goes on sharing it without these files. To remove it, first run this in a terminal opened as administrator:$\r$\n$\r$\ndeskstream service off$\r$\n$\r$\nUninstall the rest anyway?" /SD IDNO IDYES +3
    SetErrorLevel 2
    Quit
  ${EndIf}
  !insertmacro WAIT_FOR_ALL
  !insertmacro PATH remove
  ; Only what was installed: the folder may hold other things.
  Delete "$INSTDIR\deskstream.exe"
  Delete "$INSTDIR\deskstream-view.exe"
  Delete "$INSTDIR\deskstream-ui.exe"
  Delete "$INSTDIR\deskstream-input.dll"
  Delete "$INSTDIR\path.ps1"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Deskstream.lnk"
  Delete "$SMPROGRAMS\Deskstream Viewer.lnk"
  DeleteRegValue HKCU "${RUN}" "Deskstream"
  DeleteRegValue HKCU "${RUN}" "DeskstreamTray"
  DeleteRegKey HKCU "${KEY}"
  ${If} ${FileExists} "$APPDATA\deskstream\*.*"
    MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONQUESTION "Also delete the settings and paired browsers of this computer?" /SD IDNO IDNO +2
    RMDir /r "$APPDATA\deskstream"
  ${EndIf}
SectionEnd
