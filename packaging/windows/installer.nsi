Unicode True
!include "MUI2.nsh"

Name "Mend ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Mend"
InstallDirRegKey HKCU "Software\Mend" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!define MUI_ICON "..\icons\mend.ico"
!define MUI_UNICON "..\icons\mend.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\mend-app.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start Mend"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "Mend" SecMain
  SetOutPath "$INSTDIR"
  File "${STAGE_DIR}\mend-app.exe"
  File "${STAGE_DIR}\mend.exe"
  File "${STAGE_DIR}\mend.ico"
  File "${STAGE_DIR}\README.md"

  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\Mend"
  CreateShortcut "$SMPROGRAMS\Mend\Mend.lnk" "$INSTDIR\mend-app.exe" "" "$INSTDIR\mend.ico" 0
  CreateShortcut "$SMPROGRAMS\Mend\Uninstall Mend.lnk" "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "Software\Mend" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend" "DisplayName" "Mend"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend" "DisplayIcon" "$INSTDIR\mend.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend" "Publisher" "8bury"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend" "URLInfoAbout" "https://github.com/8bury/mend"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\Mend\Mend.lnk"
  Delete "$SMPROGRAMS\Mend\Uninstall Mend.lnk"
  RMDir "$SMPROGRAMS\Mend"

  Delete "$INSTDIR\mend-app.exe"
  Delete "$INSTDIR\mend.exe"
  Delete "$INSTDIR\mend.ico"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mend"
  DeleteRegKey HKCU "Software\Mend"
SectionEnd
