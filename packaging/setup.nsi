; Windows setup for the current user, no administrator rights needed. Built by packaging/build.sh
Unicode true
!include MUI2.nsh
Name "Hadali Download Manager"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\HDM"
RequestExecutionLevel user
SetCompressor /SOLID lzma
; The installed files get the time of the installation. So the setup does not say when and where it was built.
SetDateSave off
!define MUI_ICON "${SRC}/packaging/hdm.ico"
!define MUI_UNICON "${SRC}/packaging/hdm.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\hdm.exe"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!define CRX "Software\Google\Chrome\Extensions\gkgniefgipdjpaodpgjdinljmfolnikg"
!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\HDM"

; Waits until no copy runs any more, otherwise the program file cannot be replaced.
!macro CloseHdm
  nsExec::Exec 'taskkill /IM hdm.exe /F'
  Pop $0
  Sleep 500
!macroend

; Until version 0.2 the program was called Grab. Its own uninstaller takes it away; the list and the settings stay and HDM copies them.
!define OLD "$LOCALAPPDATA\Programs\Grab"

Section
  !insertmacro CloseHdm
  IfFileExists "${OLD}\uninstall.exe" 0 nograb
    ExecWait '"${OLD}\uninstall.exe" /S _?=${OLD}'
    Delete "${OLD}\uninstall.exe"
    RMDir "${OLD}"
  nograb:
  SetOutPath "$INSTDIR"
  File "${SRC}/target/x86_64-pc-windows-gnu/release/hdm.exe"
  File "${FFMPEG}/ffmpeg.exe"
  File /oname=ffmpeg-LICENSE.txt "${FFMPEG}/LICENSE.txt"
  File /oname=LICENSE.txt "${SRC}/LICENSE"
  RMDir /r "$INSTDIR\extension"
  SetOutPath "$INSTDIR\extension"
  File /r "${SRC}/target/extension/*"
  ; Helium and other browsers built from plain Chromium read this entry, install the file and ask their user once. IDM does the same.
  ; Chrome and Edge take such extensions only from their stores, so Edge gets no entry (it has its own place).
  SetOutPath "$INSTDIR"
  File "${SRC}/packaging/hdm.crx"
  WriteRegStr HKCU "${CRX}" "path" "$INSTDIR\hdm.crx"
  WriteRegStr HKCU "${CRX}" "version" "${VERSION}"
  SetOutPath "$INSTDIR\firefox"
  ; Firefox keeps the file open while the add-on is loaded: it can be renamed then, but not overwritten.
  Delete "$INSTDIR\firefox\*.tmp"
  GetTempFileName $0 "$INSTDIR\firefox"
  Delete "$0"
  Rename "$INSTDIR\firefox\hdm-firefox.xpi" "$0"
  File "${SRC}/dist/firefox/hdm-firefox.xpi"
  Delete "$0"
  SetOutPath "$INSTDIR"
  CreateShortcut "$SMPROGRAMS\Hadali Download Manager.lnk" "$INSTDIR\hdm.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "${UNINST}" "DisplayName" "Hadali Download Manager (HDM)"
  WriteRegStr HKCU "${UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST}" "DisplayIcon" "$INSTDIR\hdm.exe"
  WriteRegStr HKCU "${UNINST}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST}" "NoRepair" 1
  ; Windows remembers icons. This makes it look again (SHCNE_ASSOCCHANGED).
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'
  ; Tells the browsers where the program is.
  nsExec::Exec '"$INSTDIR\hdm.exe" --connect'
  Pop $0
SectionEnd

!macro Unlink BROWSER
  DeleteRegKey HKCU "Software\${BROWSER}\NativeMessagingHosts\hadali.hdm.helper"
!macroend

; The list and the settings in %LOCALAPPDATA%\hdm stay, and so do all downloads.
Section "Uninstall"
  !insertmacro CloseHdm
  !insertmacro Unlink "Microsoft\Edge"
  !insertmacro Unlink "Google\Chrome"
  !insertmacro Unlink "Chromium"
  !insertmacro Unlink "BraveSoftware\Brave-Browser"
  !insertmacro Unlink "Vivaldi"
  !insertmacro Unlink "imput\Helium"
  !insertmacro Unlink "Mozilla"
  DeleteRegKey HKCU "${CRX}"
  Delete "$INSTDIR\hdm.crx"
  RMDir /r "$INSTDIR\extension"
  Delete "$INSTDIR\firefox\hdm-firefox.xpi"
  Delete "$INSTDIR\firefox\*.tmp"
  RMDir "$INSTDIR\firefox"
  Delete "$INSTDIR\hdm.exe"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\ffmpeg.exe"
  Delete "$INSTDIR\ffmpeg-LICENSE.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Hadali Download Manager.lnk"
  DeleteRegKey HKCU "${UNINST}"
SectionEnd
