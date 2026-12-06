; Per-user Windows installer for rmclient, built by scripts/package.sh with NSIS 3:
;   makensis /DVERSION=<version> /DSRC=<packed folder> /DFILES=<uninstall list> /DOUTFILE=<setup.exe> windows-installer.nsi
; <uninstall list> is an .nsh file with a `Delete "$INSTDIR\<name>"` line per packed file.
; Installs the portable zip's files into %LOCALAPPDATA%\Programs\rmclient with no admin rights,
; so the built-in updater (src/update.rs install) can replace them in place later. Adds a Start
; menu shortcut and an uninstaller listed in Settings > Apps (HKCU). Unsigned.
; Pass /S for a silent install.

Unicode true
!include "MUI2.nsh"

Name "rmclient ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\rmclient"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\rmclient"

; rmclient's own icon (assets/icon/rmclient.ico, packed beside the executables): rmclient.exe
; carries no icon resource, so the installer, the shortcut and Settings > Apps use the file.
!define MUI_ICON "${SRC}\rmclient.ico"
!define MUI_UNICON "${SRC}\rmclient.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\rmclient.exe"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "rmclient"
  SetOutPath "$INSTDIR"
  File "${SRC}\*.*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\rmclient.lnk" "$INSTDIR\rmclient.exe" "" "$INSTDIR\rmclient.ico"
  WriteRegStr HKCU "${UNINST}" "DisplayName" "rmclient"
  WriteRegStr HKCU "${UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST}" "DisplayIcon" "$INSTDIR\rmclient.ico"
  WriteRegStr HKCU "${UNINST}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST}" "NoRepair" 1
SectionEnd

; Removes what the installer and the updater put in the program folder, by name, then the
; folder if it is empty (it may be one the user picked). The user's data in %APPDATA%\rmclient
; and %LOCALAPPDATA%\rmclient is kept.
Section "Uninstall"
  Delete "$SMPROGRAMS\rmclient.lnk"
  !include "${FILES}"
  Delete "$INSTDIR\*.old"
  RMDir /r "$INSTDIR\.rmclient-update"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINST}"
SectionEnd
