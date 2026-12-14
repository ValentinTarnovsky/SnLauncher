; SnLauncher installer hooks (Tauri NSIS).

; Before the files go: take the snl CLI off the user PATH and remove its copy in
; %APPDATA%\SnLauncher\bin, when this installation is the one that put it there.
!macro NSIS_HOOK_PREUNINSTALL
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --uninstall-cli'
!macroend
