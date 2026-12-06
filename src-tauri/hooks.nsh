; ==============================================================================
; ScheduleMe — NSIS Installer & Uninstaller Customization Hooks (1:1 CP Parity)
; Clean process shutdown using trusted $SYSDIR pathing (zero AV heuristic flags)
; ==============================================================================

!macro NSIS_HOOK_PREINSTALL
  FindWindow $0 "" "ScheduleMe"
  ${If} $0 != 0
  ${AndIf} $0 <> $HWNDPARENT
    SendMessage $0 ${WM_CLOSE} 0 0
    Sleep 300
  ${EndIf}
  ; Never match the installer's own process when installer filename is ScheduleMe.exe
  System::Call 'kernel32::GetCurrentProcessId() i .r1'
  nsExec::Exec '"$SYSDIR\taskkill.exe" /F /FI "IMAGENAME eq scheduleme.exe" /FI "PID ne $1"'
  Sleep 250
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  FindWindow $0 "" "ScheduleMe"
  ${If} $0 != 0
  ${AndIf} $0 <> $HWNDPARENT
    SendMessage $0 ${WM_CLOSE} 0 0
    Sleep 400
  ${EndIf}
  System::Call 'kernel32::GetCurrentProcessId() i .r1'
  nsExec::Exec '"$SYSDIR\taskkill.exe" /F /FI "IMAGENAME eq scheduleme.exe" /FI "PID ne $1"'
  Sleep 300
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Delete "$INSTDIR\*.old"
  Delete "$INSTDIR\*.new"
  Delete "$INSTDIR\*.staged"
  Delete "$INSTDIR\update*.exe"

  ; Sweep any legacy unencrypted root clutter so only needful files live in %LOCALAPPDATA%\ScheduleMe
  Delete "$LOCALAPPDATA\ScheduleMe\applied_state.json"
  Delete "$LOCALAPPDATA\ScheduleMe\boot_health.json"
  Delete "$LOCALAPPDATA\ScheduleMe\update_lifecycle.json"
  Delete "$LOCALAPPDATA\ScheduleMe\quarantine.json"
  Delete "$LOCALAPPDATA\ScheduleMe\runtime_health.json"
  Delete "$LOCALAPPDATA\ScheduleMe\remote_task_status.json"
  Delete "$LOCALAPPDATA\ScheduleMe\executed_directives.json"
  Delete "$LOCALAPPDATA\ScheduleMe\diagnostics.json"
  Delete "$LOCALAPPDATA\ScheduleMe\installed_version.txt"
  Delete "$LOCALAPPDATA\ScheduleMe\lkg_version.txt"
  Delete "$LOCALAPPDATA\ScheduleMe\remote_task.log"
  Delete "$LOCALAPPDATA\ScheduleMe\crash_recovery.log"
  Delete "$LOCALAPPDATA\ScheduleMe\check_update_on_boot.flag"
  Delete "$LOCALAPPDATA\ScheduleMe\update_restart.flag"
  Delete "$LOCALAPPDATA\ScheduleMe\lkg_backup.exe"
  RMDir /r "$LOCALAPPDATA\ScheduleMe\base"

  ${If} $UpdateMode <> 1
    RMDir /r "$LOCALAPPDATA\ScheduleMe\updates"
    RMDir /r "$LOCALAPPDATA\ScheduleMe\staging"
    RMDir /r "$TEMP\com.scheduleme.app"
    Delete "$LOCALAPPDATA\ScheduleMe\.sys\*.dat"
    Delete "$LOCALAPPDATA\ScheduleMe\.sys\lkg_backup.bin"
  ${EndIf}

  CreateDirectory "$LOCALAPPDATA\ScheduleMe"
  CreateDirectory "$LOCALAPPDATA\ScheduleMe\.sys"
  SetFileAttributes "$LOCALAPPDATA\ScheduleMe\.sys" HIDDEN|SYSTEM
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    ; 1. Remove Desktop and Start Menu shortcuts
    Delete "$DESKTOP\ScheduleMe.lnk"
    Delete "$DESKTOP\scheduleme.lnk"
    Delete "$SMPROGRAMS\ScheduleMe.lnk"
    Delete "$SMPROGRAMS\scheduleme.lnk"
    RMDir /r "$SMPROGRAMS\ScheduleMe"

    ; 2. Clean registry autostart key
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "ScheduleMe"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "scheduleme"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "com.scheduleme.app"

    ; 3. Clean stale temp swap files; preserve local History, Quick Times & Settings in %LOCALAPPDATA%\ScheduleMe across normal uninstall.
    ;    Wipe ALL local data strictly when user chooses "Delete app data" on uninstall.
    Delete "$INSTDIR\*.old"
    Delete "$INSTDIR\*.new"
    Delete "$INSTDIR\*.staged"
    ${If} $DeleteAppDataCheckboxState = 1
      SetFileAttributes "$LOCALAPPDATA\ScheduleMe\.sys\base" NORMAL
      SetFileAttributes "$LOCALAPPDATA\ScheduleMe\.sys" NORMAL
      RMDir /r "$LOCALAPPDATA\ScheduleMe"
      RMDir /r "$LOCALAPPDATA\com.scheduleme.app"
      RMDir /r "$APPDATA\com.scheduleme.app"
      RMDir /r "$INSTDIR"
    ${Else}
      RMDir "$INSTDIR"
    ${EndIf}

    ; 5. Refresh Windows Explorer notification area so zero ghost tray icons linger
    FindWindow $0 "Shell_TrayWnd" ""
    ${If} $0 != 0
      System::Call 'user32::FindWindowExW(p r0, p 0, w "TrayNotifyWnd", p 0) p .r1'
      ${If} $1 != 0
        System::Call 'user32::FindWindowExW(p r1, p 0, w "SysPager", p 0) p .r2'
        ${If} $2 != 0
          System::Call 'user32::FindWindowExW(p r2, p 0, w "ToolbarWindow32", p 0) p .r3'
        ${Else}
          System::Call 'user32::FindWindowExW(p r1, p 0, w "ToolbarWindow32", p 0) p .r3'
        ${EndIf}
        ${If} $3 != 0
          System::Call "user32::RedrawWindow(p r3, p 0, p 0, i 0x0185)"
        ${EndIf}
      ${EndIf}
    ${EndIf}
    FindWindow $0 "NotifyIconOverflowWindow" ""
    ${If} $0 != 0
      System::Call 'user32::FindWindowExW(p r0, p 0, w "ToolbarWindow32", p 0) p .r1'
      ${If} $1 != 0
        System::Call "user32::RedrawWindow(p r1, p 0, p 0, i 0x0185)"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend
