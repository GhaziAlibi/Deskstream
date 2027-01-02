; Installs `deskstream-view` on its own, for computers that only watch. From the top folder:
;   makensis -DVERSION=0.1.0 -DVIEW=/full/path/deskstream-view.exe -DOUT=/full/path/deskstream-view-setup.exe deploy/windows/viewer.nsi
; Silent: setup.exe /S, and with another folder: /D=C:\folder
!define NAME "Deskstream Viewer"
!include common.nsh

!define MUI_FINISHPAGE_TEXT "Next, open Deskstream Viewer from the Start menu and type the address of your server."
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!macro WAIT
  !insertmacro WAIT_UNTIL_CLOSED "deskstream-view.exe" "Deskstream Viewer is open. Close its window, and try again."
!macroend

Section "Deskstream Viewer" main
  !insertmacro WAIT
  SetOutPath "$INSTDIR"
  File "/oname=deskstream-view.exe" "${VIEW}"
  File "path.ps1"
  File "/oname=LICENSE.txt" "../../LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  !insertmacro PATH add
  !insertmacro REGISTER "deskstream-view.exe" ${main}
SectionEnd

Section "Uninstall"
  !insertmacro WAIT
  !insertmacro PATH remove
  ; Only what was installed: the folder may hold other things.
  Delete "$INSTDIR\deskstream-view.exe"
  Delete "$INSTDIR\path.ps1"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  DeleteRegKey HKCU "${KEY}"
  ${If} ${FileExists} "$APPDATA\deskstream\viewer.json"
    MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONQUESTION "Also forget your servers, with their logins and computers?" /SD IDNO IDNO +3
    Delete "$APPDATA\deskstream\viewer.json"
    ; Only if nothing of Deskstream itself is in it.
    RMDir "$APPDATA\deskstream"
  ${EndIf}
SectionEnd
