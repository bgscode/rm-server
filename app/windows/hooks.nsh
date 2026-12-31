; Versions 1 and 2 were a different kind of app, installed in another folder.
; Bring their keys over, then remove them. Saved APIs in %APPDATA%\RM Server are never touched.
!define OLD_KEY "Software\724f1d80-0d28-513e-945c-287a10115c1b"

!macro RemoveOldApp ROOT
  ReadRegStr $R1 ${ROOT} "${OLD_KEY}" "InstallLocation"
  ${If} $R1 != ""
  ${AndIf} ${FileExists} "$R1\resources\app.asar"
    ${IfNot} ${FileExists} "$APPDATA\RM Server\.env"
    ${AndIf} ${FileExists} "$R1\resources\.env"
      CreateDirectory "$APPDATA\RM Server"
      CopyFiles /SILENT "$R1\resources\.env" "$APPDATA\RM Server\.env"
    ${EndIf}
    ; _?= makes it wait until the old app is gone
    ExecWait '"$R1\Uninstall RM Server.exe" /currentuser /S _?=$R1'
    RMDir /r "$R1"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; The five-minute check must not start the app while its files are being replaced.
  nsExec::Exec 'schtasks /Change /TN "RM Server Keepalive" /DISABLE'
  Pop $R0
  ; No /T: during an automatic update this installer was started by the app itself.
  nsExec::Exec 'taskkill /F /IM "RM Server.exe"'
  Pop $R0
  Sleep 1000
  !insertmacro RemoveOldApp HKCU
!macroend

!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec 'schtasks /Change /TN "RM Server Keepalive" /ENABLE'
  Pop $R0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'taskkill /F /IM "RM Server.exe"'
  Pop $R0
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; During an update the new version needs these.
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "RM Server"
    nsExec::Exec 'schtasks /Delete /F /TN "RM Server"'
    Pop $R0
    nsExec::Exec 'schtasks /Delete /F /TN "RM Server Keepalive"'
    Pop $R0
  ${EndIf}
!macroend
