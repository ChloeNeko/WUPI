; WUPI's installer hooks (tauri.conf.json bundle > windows > nsis > installerHooks).
;
; The WUPI folder holds WUPI.exe and its own folders (src-tauri/src/folder.rs). The uninstaller
; has to stay beside WUPI.exe, where Windows runs it from when WUPI is uninstalled (somewhere like
; the temp folder gets cleaned out, and then WUPI couldn't be uninstalled), so it's hidden there.

!macro NSIS_HOOK_POSTINSTALL
  SetFileAttributes "$INSTDIR\uninstall.exe" HIDDEN
!macroend

; Uninstalling with "Delete the application data" ticked takes WUPI's own folders too: stories,
; settings, models, everything. Without it they stay, so a reinstall picks up where it left off.
; Never while updating.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    RMDir /r "$INSTDIR\Backups"
    RMDir /r "$INSTDIR\Data"
    RMDir /r "$INSTDIR\Engine"
    RMDir /r "$INSTDIR\Logs"
    RMDir /r "$INSTDIR\Models"
    RMDir /r "$INSTDIR\Saves"
    RMDir "$INSTDIR"
  ${EndIf}
!macroend
