; Audio Chill installer hooks.
;
; Before 0.7.0 this app was "Audio MultiOut", installed to its own folder with
; its own uninstall entry, Start-menu shortcut and startup entry. The new name
; would otherwise sit beside it, so a machine could end up with both, and both
; launching at sign-in. Settings are untouched: they live under the unchanged
; identifier (com.audiomultiout.app), so devices, presets and keys carry over.

!macro NSIS_HOOK_PREINSTALL
  ; Stop the old copy so its files can go.
  nsExec::Exec 'taskkill /F /IM audio-multiout-gui.exe'
  ; The old startup entry is left alone: on first launch the app moves it to
  ; "Audio Chill" (autostart::migrate_name), so sign-in launch survives.
  ; The old uninstall entry, Start-menu shortcut and install folder.
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Audio MultiOut" "InstallLocation"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Audio MultiOut"
  DeleteRegKey HKCU "Software\audiomultiout\Audio MultiOut"
  Delete "$SMPROGRAMS\Audio MultiOut.lnk"
  Delete "$DESKTOP\Audio MultiOut.lnk"
  StrCmp $0 "" +3 0
    StrCpy $0 $0 "" ; keep as-is
    RMDir /r "$0"
  RMDir /r "$LOCALAPPDATA\Audio MultiOut"
!macroend
