; SnLauncher installer hooks (Tauri NSIS).

; Before the files go: take the snl CLI off the user PATH and remove its copy in
; %APPDATA%\SnLauncher\bin, when this installation is the one that put it there.
; Tauri runs this hook before it asks to close a running SnLauncher, and that prompt can still
; cancel the uninstall: so it is asked here first (Tauri's own check then finds nothing open).
; An update keeps all of it: the new version is about to use it.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --uninstall-cli'
  ${EndIf}
!macroend
