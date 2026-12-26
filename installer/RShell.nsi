; RShell per-user installer (NSIS 3)
Unicode True
!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef STAGE_DIR
  !define STAGE_DIR "..\dist\RShell-${VERSION}-win-x64"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\dist\RShell_${VERSION}_x64-setup.exe"
!endif

Name "RShell ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\RShell"
InstallDirRegKey HKCU "Software\RShell" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "nsDialogs.nsh"

Var OldInstallDir
Var SkillPiCheck
Var SkillClaudeCheck
Var SkillCustomCheck
Var SkillCustomEdit
Var SkillCustomBrowse
Var SkillPi
Var SkillClaude
Var SkillCustom
Var SkillCustomPath

!define MUI_ABORTWARNING
!define MUI_ICON "..\apps\gui\src-tauri\icons\icon.ico"
!define MUI_UNICON "..\apps\gui\src-tauri\icons\icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\rshell-gui.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch RShell"
!define MUI_DIRECTORYPAGE_TEXT_TOP "Choose where RShell is installed. The selected directory is added to your user PATH automatically, so rshell.exe can be run from any terminal. Administrator rights are not required for the default location."

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
Page custom SkillTargetsPage SkillTargetsLeave
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Function StopRShellProcesses
  ; Ask daemon to exit cleanly first (also terminates sessions), wait up to ~5s.
  IfFileExists "$INSTDIR\rshell.exe" 0 skip_stop
  nsExec::ExecToLog '"$INSTDIR\rshell.exe" daemon stop'
  Sleep 3000
  skip_stop:
  ; Processes may already be stopped; silence "not found" output instead of logging it.
  nsExec::Exec 'taskkill /IM rshell-gui.exe /F'
  Pop $0
  nsExec::Exec 'taskkill /IM rshelld.exe /F'
  Pop $0
  Sleep 500
FunctionEnd

Function SkillCustomToggle
  ${NSD_GetState} $SkillCustomCheck $0
  ${If} $0 == 1
    EnableWindow $SkillCustomEdit 1
    EnableWindow $SkillCustomBrowse 1
  ${Else}
    EnableWindow $SkillCustomEdit 0
    EnableWindow $SkillCustomBrowse 0
  ${EndIf}
FunctionEnd

Function SkillCustomBrowseClick
  ${NSD_GetText} $SkillCustomEdit $0
  nsDialogs::SelectFolderDialog "Select custom skills root directory" "$0"
  Pop $0
  ${If} $0 != error
    ${NSD_SetText} $SkillCustomEdit "$0"
  ${EndIf}
FunctionEnd

Function SkillTargetsPage
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  ${NSD_CreateLabel} 0 0 100% 20u "Select which Agent skill directories should receive the RShell skill (installed as <skills-root>\\rshell):"
  Pop $0

  ${NSD_CreateCheckbox} 0 24u 100% 12u "PI Agent ($PROFILE\.pi\agent\skills\rshell)"
  Pop $SkillPiCheck
  ${If} $SkillPi == "1"
    ${NSD_Check} $SkillPiCheck
  ${EndIf}

  ${NSD_CreateCheckbox} 0 40u 100% 12u "Claude Code ($PROFILE\.claude\skills\rshell)"
  Pop $SkillClaudeCheck
  ${If} $SkillClaude == "1"
    ${NSD_Check} $SkillClaudeCheck
  ${EndIf}

  ${NSD_CreateCheckbox} 0 56u 100% 12u "Custom skills root directory (install to <dir>\\rshell)"
  Pop $SkillCustomCheck
  ${If} $SkillCustom == "1"
    ${NSD_Check} $SkillCustomCheck
  ${EndIf}

  ${NSD_CreateText} 0 74u 240u 12u "$SkillCustomPath"
  Pop $SkillCustomEdit
  ${NSD_CreateButton} 246u 73u 48u 14u "Browse..."
  Pop $SkillCustomBrowse

  ${NSD_OnClick} $SkillCustomCheck SkillCustomToggle
  ${NSD_OnClick} $SkillCustomBrowse SkillCustomBrowseClick
  Call SkillCustomToggle

  nsDialogs::Show
FunctionEnd

Function SkillTargetsLeave
  ${NSD_GetState} $SkillPiCheck $0
  StrCpy $SkillPi $0
  ${NSD_GetState} $SkillClaudeCheck $0
  StrCpy $SkillClaude $0
  ${NSD_GetState} $SkillCustomCheck $0
  StrCpy $SkillCustom $0
  ${NSD_GetText} $SkillCustomEdit $1
  StrCpy $SkillCustomPath $1

  ${If} $SkillCustom == 1
    ${If} $SkillCustomPath == ""
      MessageBox MB_ICONEXCLAMATION|MB_OK "Please enter a custom skills root directory or uncheck the custom option."
      Abort
    ${EndIf}
  ${EndIf}
  ${If} $SkillPi == 0
    ${If} $SkillClaude == 0
      ${If} $SkillCustom == 0
        MessageBox MB_ICONEXCLAMATION|MB_OK "Select at least one Agent skill target."
        Abort
      ${EndIf}
    ${EndIf}
  ${EndIf}
FunctionEnd

Section "RShell (required)" SEC_CORE
  SectionIn RO
  Call StopRShellProcesses
  SetOutPath "$INSTDIR"
  File /r "${STAGE_DIR}\*.*"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ReadRegStr $OldInstallDir HKCU "Software\RShell" "InstallDir"
  WriteRegStr HKCU "Software\RShell" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\RShell" "Version" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell" "DisplayName" "RShell ${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell" "Publisher" "RShell"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell" "EstimatedSize" $0

  CreateDirectory "$SMPROGRAMS\RShell"
  CreateShortCut "$SMPROGRAMS\RShell\RShell.lnk" "$INSTDIR\rshell-gui.exe" "" "$INSTDIR\rshell-gui.exe" 0
  CreateShortCut "$SMPROGRAMS\RShell\Uninstall RShell.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\uninstall.exe" 0
  CreateShortCut "$DESKTOP\RShell.lnk" "$INSTDIR\rshell-gui.exe" "" "$INSTDIR\rshell-gui.exe" 0

  ; If the installation directory changed during an upgrade, remove the old PATH entry first.
  StrCmp $OldInstallDir "" skip_old_path
  StrCmp $OldInstallDir "$INSTDIR" skip_old_path
  IfFileExists "$INSTDIR\resources\scripts\uninstall-path.ps1" 0 skip_old_path
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\uninstall-path.ps1" "$OldInstallDir"'
  skip_old_path:

  ; If upgrading from a different directory, clean old skills and remove the old install directory.
  StrCmp $OldInstallDir "" skip_old_cleanup
  StrCmp $OldInstallDir "$INSTDIR" skip_old_cleanup
  IfFileExists "$OldInstallDir\installed-skills.txt" 0 skip_old_skill
  IfFileExists "$OldInstallDir\resources\scripts\uninstall-skill.ps1" 0 skip_old_skill
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$OldInstallDir\resources\scripts\uninstall-skill.ps1" -RecordFile "$OldInstallDir\installed-skills.txt"'
  skip_old_skill:
  RMDir /r "$OldInstallDir"
  skip_old_cleanup:

  ; Add the chosen install directory to the current user's PATH for global rshell.exe CLI usage.
  IfFileExists "$INSTDIR\resources\scripts\install-path.ps1" 0 skip_path
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\install-path.ps1" "$INSTDIR"'
  skip_path:

  ; Install the maintained RShell skill into selected Agent skill directories.
  ; During upgrades, remove skills recorded by the previous installation first.
  IfFileExists "$INSTDIR\installed-skills.txt" 0 skill_cleanup_done
  IfFileExists "$INSTDIR\resources\scripts\uninstall-skill.ps1" 0 skill_cleanup_done
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\uninstall-skill.ps1" -RecordFile "$INSTDIR\installed-skills.txt"'
  skill_cleanup_done:
  Delete "$INSTDIR\installed-skills.txt"
  IfFileExists "$INSTDIR\resources\skills\rshell\SKILL.md" 0 skill_install_done
  IfFileExists "$INSTDIR\resources\scripts\install-skill.ps1" 0 skill_install_done
  StrCmp $SkillPi "1" 0 skill_no_pi
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\install-skill.ps1" -Source "$INSTDIR\resources\skills\rshell" -TargetRoot "$PROFILE\.pi\agent\skills" -RecordFile "$INSTDIR\installed-skills.txt"'
  skill_no_pi:
  StrCmp $SkillClaude "1" 0 skill_no_claude
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\install-skill.ps1" -Source "$INSTDIR\resources\skills\rshell" -TargetRoot "$PROFILE\.claude\skills" -RecordFile "$INSTDIR\installed-skills.txt"'
  skill_no_claude:
  StrCmp $SkillCustom "1" 0 skill_install_done
  StrCmp $SkillCustomPath "" skill_install_done
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\install-skill.ps1" -Source "$INSTDIR\resources\skills\rshell" -TargetRoot "$SkillCustomPath" -RecordFile "$INSTDIR\installed-skills.txt"'
  skill_install_done:
SectionEnd

Section "Auto-start daemon at login (optional)" SEC_START
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "RShellDaemon" '"$INSTDIR\rshelld.exe"'
SectionEnd

Section "Uninstall"
  Call un.StopAndRemove
SectionEnd

Function un.StopAndRemove
  ; Processes may already be stopped; silence "not found" output instead of logging it.
  nsExec::Exec 'taskkill /IM rshell-gui.exe /F'
  Pop $0
  IfFileExists "$INSTDIR\rshell.exe" 0 skip_udaemon
  nsExec::ExecToLog '"$INSTDIR\rshell.exe" daemon stop'
  Sleep 2500
  skip_udaemon:
  nsExec::Exec 'taskkill /IM rshelld.exe /F'
  Pop $0
  Sleep 500

  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "RShellDaemon"
  IfFileExists "$INSTDIR\resources\scripts\uninstall-path.ps1" 0 skip_upath
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\uninstall-path.ps1" "$INSTDIR"'
  skip_upath:

  IfFileExists "$INSTDIR\resources\scripts\uninstall-skill.ps1" 0 skip_uskill
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\uninstall-skill.ps1" -RecordFile "$INSTDIR\installed-skills.txt"'
  skip_uskill:

  Delete "$SMPROGRAMS\RShell\RShell.lnk"
  Delete "$SMPROGRAMS\RShell\Uninstall RShell.lnk"
  RMDir "$SMPROGRAMS\RShell"
  Delete "$DESKTOP\RShell.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell"
  DeleteRegKey HKCU "Software\RShell"
  Delete "$INSTDIR\uninstall.exe"

  IfSilent keep_user_data
  MessageBox MB_YESNO|MB_ICONQUESTION "Also remove RShell user data?$\nThis deletes profiles, keys, known hosts, logs, settings and saved credentials in %LOCALAPPDATA%\RShell and Windows Credential Manager (RShell/*). Select No to keep them." IDNO keep_user_data
    IfFileExists "$INSTDIR\resources\scripts\cleanup-credentials.ps1" 0 skip_creds
    nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\scripts\cleanup-credentials.ps1"'
    skip_creds:
    RMDir /r "$LOCALAPPDATA\RShell"
  keep_user_data:

  RMDir /r "$INSTDIR"
FunctionEnd

Function .onInit
  ; Defaults for silent install: install the skill for PI Agent unless overridden.
  StrCpy $SkillPi "1"
  StrCpy $SkillClaude "0"
  StrCpy $SkillCustom "0"
  StrCpy $SkillCustomPath ""
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/SKILL_PI=" $R1
  ${IfNot} ${Errors}
    StrCpy $SkillPi $R1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/SKILL_CLAUDE=" $R1
  ${IfNot} ${Errors}
    StrCpy $SkillClaude $R1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/SKILL_CUSTOM=" $R1
  ${IfNot} ${Errors}
    ${If} $R1 != ""
      StrCpy $SkillCustomPath $R1
      StrCpy $SkillCustom "1"
    ${EndIf}
  ${EndIf}

  ; Keep single-instance behavior sane during upgrade: stop running binaries before file copy.
  IfFileExists "$INSTDIR\rshell.exe" 0 no_init_stop
  nsExec::ExecToLog '"$INSTDIR\rshell.exe" daemon stop'
  Sleep 2000
  no_init_stop:
FunctionEnd
