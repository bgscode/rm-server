; Close the running app so the new exe can overwrite files.
; No /T: during an automatic update this installer was started by the app, and
; killing the whole process tree would kill the installer too.
; Never abort if it is not running. Never delete AppData (saved APIs).
!macro StopRmServer
  nsExec::ExecToStack 'schtasks /Change /TN "RM Server Keepalive" /DISABLE'
  Pop $0
  nsExec::ExecToStack 'schtasks /Change /TN "RM Server" /DISABLE'
  Pop $0
  nsExec::ExecToStack 'cmd /C taskkill /F /IM "RM Server.exe" >nul 2>&1'
  Pop $0
  Sleep 1200
  nsExec::ExecToStack 'cmd /C taskkill /F /IM "RM Server.exe" >nul 2>&1'
  Pop $0
  Sleep 600
!macroend

; Older versions kept the keys inside the install folder, which is replaced now.
; Move them to the data folder first. ReadEnvStr, because $APPDATA changes for all-user installs.
!macro KeepSettings
  ReadEnvStr $0 APPDATA
  ${If} $0 != ""
  ${AndIfNot} ${FileExists} "$0\RM Server\.env"
  ${AndIf} ${FileExists} "$INSTDIR\resources\.env"
    CreateDirectory "$0\RM Server"
    CopyFiles /SILENT "$INSTDIR\resources\.env" "$0\RM Server\.env"
  ${EndIf}
!macroend

; On a PC without RM Server, electron-builder asks Windows for the programs folder and then reads
; far past the end of the answer, which crashes the installer more often than not.
; It skips that when the folder is already known, so name it first.
!macro preInit
  SetRegView 64
  ReadRegStr $0 HKLM "Software\${APP_GUID}" InstallLocation
  ReadRegStr $1 HKCU "Software\${APP_GUID}" InstallLocation
  ${If} "$0$1" == ""
    WriteRegStr HKCU "Software\${APP_GUID}" InstallLocation "$LOCALAPPDATA\Programs\${APP_FILENAME}"
  ${EndIf}
!macroend

!macro customInit
  !insertmacro KeepSettings
  !insertmacro StopRmServer
!macroend

!macro customInstall
  !insertmacro StopRmServer
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "RM Server" '"$INSTDIR\RM Server.exe" --hidden'
  nsExec::ExecToLog 'schtasks /Create /F /RL LIMITED /SC ONLOGON /DELAY 0000:20 /TN "RM Server" /TR "\"$INSTDIR\RM Server.exe\" --hidden"'
  nsExec::ExecToLog 'schtasks /Create /F /RL LIMITED /SC MINUTE /MO 5 /TN "RM Server Keepalive" /TR "\"$INSTDIR\RM Server.exe\" --hidden --keepalive"'
!macroend

; Uninstall removes startup tasks only. Saved APIs stay in %APPDATA%\RM Server.
!macro customUnInstall
  nsExec::ExecToStack 'cmd /C taskkill /F /IM "RM Server.exe" /T >nul 2>&1'
  Pop $0
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "RM Server"
  nsExec::ExecToLog 'schtasks /Delete /F /TN "RM Server"'
  nsExec::ExecToLog 'schtasks /Delete /F /TN "RM Server Keepalive"'
!macroend
