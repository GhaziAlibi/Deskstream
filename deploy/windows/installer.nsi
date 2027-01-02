; Installs `deskstream` for the current user, without administrator rights. From the top folder:
;   makensis -DVERSION=0.1.0 -DEXE=/full/path/deskstream.exe -DUI=/full/path/deskstream-ui.exe -DINPUT=/full/path/deskstream-input.dll -DOUT=/full/path/deskstream-setup.exe deploy/windows/installer.nsi
; Silent: setup.exe /S, and with another folder: /D=C:\folder
!define NAME "Deskstream"
!include common.nsh

!define RUN "Software\Microsoft\Windows\CurrentVersion\Run"

!define MUI_FINISHPAGE_TEXT "Next, open Deskstream from the Start menu and connect this computer to your server."
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!macro WAIT_FOR_ALL
  !insertmacro WAIT_UNTIL_CLOSED "deskstream-ui.exe" "Deskstream is open. Close its window, quit its icon beside the clock, and try again."
  !insertmacro WAIT_UNTIL_CLOSED "deskstream.exe" "Deskstream is running. Stop sharing, close its window, and try again."
!macroend

Section "Deskstream" main
  SectionIn RO
  !insertmacro WAIT_FOR_ALL
  ; Until 0.1.32 the viewer came with it. Now it has an installer of its own, and another folder.
  !insertmacro WAIT_UNTIL_CLOSED "deskstream-view.exe" "A shared machine is open. Close its window, and try again."
  Delete "$INSTDIR\deskstream-view.exe"
  SetOutPath "$INSTDIR"
  File "/oname=deskstream.exe" "${EXE}"
  File "/oname=deskstream-ui.exe" "${UI}"
  ; For the service, which installs it.
  File "/oname=deskstream-input.dll" "${INPUT}"
  File "path.ps1"
  File "/oname=LICENSE.txt" "../../LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  !insertmacro PATH add
  !insertmacro REGISTER "deskstream-ui.exe" ${main}

  ; Before, this opened a terminal at every login.
  ReadRegStr $0 HKCU "${RUN}" "Deskstream"
  ${If} $0 == '"$INSTDIR\deskstream.exe" share'
    WriteRegStr HKCU "${RUN}" "Deskstream" '"$INSTDIR\deskstream-ui.exe" tray share'
  ${EndIf}
SectionEnd

Section /o "Share this screen at login" login
  ; `deskstream` then notes it in its config, where the window can change it.
  WriteRegStr HKCU "${RUN}" "Deskstream" '"$INSTDIR\deskstream-ui.exe" tray share'
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${main} "The Deskstream window, and the deskstream command."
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
  Delete "$INSTDIR\deskstream-ui.exe"
  Delete "$INSTDIR\deskstream-input.dll"
  Delete "$INSTDIR\path.ps1"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  DeleteRegValue HKCU "${RUN}" "Deskstream"
  DeleteRegValue HKCU "${RUN}" "DeskstreamTray"
  DeleteRegKey HKCU "${KEY}"
  ${If} ${FileExists} "$APPDATA\deskstream\*.*"
    MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONQUESTION "Also delete the settings and paired browsers of this computer?" /SD IDNO IDYES +2
    Return
    ; All but what the viewer remembers, which is not part of this.
    FindFirst $0 $1 "$APPDATA\deskstream\*.*"
    ${DoUntil} $1 == ""
      ${If} ${FileExists} "$APPDATA\deskstream\$1\*.*"
        ${If} $1 != "."
        ${AndIf} $1 != ".."
          RMDir /r "$APPDATA\deskstream\$1"
        ${EndIf}
      ${ElseIf} $1 != "viewer.json"
        Delete "$APPDATA\deskstream\$1"
      ${EndIf}
      FindNext $0 $1
    ${Loop}
    FindClose $0
    RMDir "$APPDATA\deskstream"
  ${EndIf}
SectionEnd
