; KI's Windows installer. Per user: no admin rights, installs where KI's own
; Install and its updates expect it (%LOCALAPPDATA%\Programs\KI).
;   makensis /DVERSION=0.1.0 installer\ki.nsi   ->  target\release\KI-Setup-0.1.0.exe

Unicode true
!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\KI"

Name "KI"
OutFile "..\target\release\KI-Setup-${VERSION}.exe"
InstallDir "$LOCALAPPDATA\Programs\KI"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "KI ${VERSION}"

!include "MUI2.nsh"
!define MUI_ICON "..\assets\brand\ki.ico"
!define MUI_UNICON "..\assets\brand\ki.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\ki.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open KI"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "KI"
VIAddVersionKey "FileDescription" "KI installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "MIT"

Section
  SetOutPath "$INSTDIR"
  ; A running KI can be moved aside but not overwritten; KI deletes ki.old.exe when it starts.
  Delete "$INSTDIR\ki.old.exe"
  IfFileExists "$INSTDIR\ki.exe" 0 +2
    Rename "$INSTDIR\ki.exe" "$INSTDIR\ki.old.exe"
  File "..\target\release\ki.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\KI.lnk" "$INSTDIR\ki.exe" "" "$INSTDIR\ki.exe" 0 SW_SHOWNORMAL "" "KI code editor"

  WriteRegStr HKCU "${UNINST}" "DisplayName" "KI"
  WriteRegStr HKCU "${UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST}" "Publisher" "KI"
  WriteRegStr HKCU "${UNINST}" "DisplayIcon" "$INSTDIR\ki.exe"
  WriteRegStr HKCU "${UNINST}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\KI.lnk"
  Delete "$INSTDIR\ki.exe"
  Delete "$INSTDIR\ki.old.exe"
  Delete "$INSTDIR\ki.new.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINST}"
  ; Settings in %APPDATA%\ki and downloads in %LOCALAPPDATA%\ki stay, like other editors'.
SectionEnd
