# Runs on a throwaway GitHub Windows machine. Do not run on a PC that uses RM Server.
# test-windows.ps1 <old installer 0.0.1> <folder made by collect.sh>
param($old, $new)
$ErrorActionPreference = 'Stop'
trap { Write-Host "::error::$_"; exit 1 }
if (-not $env:GITHUB_ACTIONS) { throw 'Only for GitHub Actions' }

$version = bash scripts/version.sh
$data = Join-Path $env:APPDATA 'RM Server'
$app = Join-Path $env:LOCALAPPDATA 'RM Server'
$electron = Join-Path $env:LOCALAPPDATA 'Programs/RM Server'

function Wait-Version($wanted, $seconds, $what) {
  for ($i = 0; $i -lt $seconds; $i++) {
    try { $h = Invoke-RestMethod http://127.0.0.1:5000/health -TimeoutSec 3 } catch { $h = $null }
    if ($h -and $h.version -eq $wanted) { Write-Host "OK: $what (version $wanted)"; return }
    Start-Sleep 1
  }
  Get-ChildItem "$data/logs" -Filter *.log -ErrorAction SilentlyContinue | Get-Content -Tail 40
  throw "FAILED: $what. Running version: $($h.version)"
}
function Install($file) {
  $p = Start-Process $file -ArgumentList '/S' -PassThru
  if (-not $p.WaitForExit(180000)) { throw "$file did not finish" }
  if ($p.ExitCode -ne 0) { throw "$file exit code $($p.ExitCode)" }
}

# 1. A PC with the previous kind of app (2.1.0), its keys in the install folder as in 1.x, and running.
$previous = Join-Path $env:TEMP 'RM-Server-Setup-2.1.0.exe'
Invoke-WebRequest https://github.com/bgscode/rm-server/releases/download/v2.1.0/RM-Server-Setup-2.1.0.exe -OutFile $previous
Write-Host "::notice::2.1.0 installer: $((Get-Item $previous).Length) bytes, sha256 $((Get-FileHash $previous).Hash)"
for ($try = 1; ; $try++) {
  try { Install $previous; break } catch {
    # This is the already published installer, not the one being tested. Say what happened, then try again.
    $crash = Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Id = 1000 } -MaxEvents 1 -ErrorAction SilentlyContinue
    Write-Host "::warning::Try ${try}: $_. $(($crash.Message -split "`r?`n") -join ' ')"
    if ($try -eq 10) { throw "The 2.1.0 installer failed $try times" }
    Start-Sleep 5
  }
}
Write-Host "::notice::2.1.0 installed on try $try"
"PORT=5000`nRM_API_KEY=ci-key`nYONOLIGHT_API_URL=http://127.0.0.1:9/`nYONOLIGHT_API_KEY=ci-yono" |
  Set-Content "$electron/resources/.env" -Encoding ascii
Start-Process "$electron/RM Server.exe" '--hidden'
Wait-Version '2.1.0' 60 'the previous app runs'
Remove-Item "$data/.env" -Force -ErrorAction SilentlyContinue

# 2. The new kind of app replaces it and brings the keys along.
Install (Resolve-Path $old).Path
if (Test-Path "$electron/RM Server.exe") { throw 'The previous app was not removed' }
if (-not (Test-Path "$app/RM Server.exe")) { throw "App not found in $app" }
if (-not (Select-String -Path "$data/.env" -Pattern 'RM_API_KEY=ci-key' -Quiet)) { throw 'Keys were not brought over' }

# 3. It finds, downloads, checks and installs the newer version by itself.
python scripts/latest.py $version $new http://127.0.0.1:5997
$web = Start-Process python -ArgumentList '-m', 'http.server', '5997', '--bind', '127.0.0.1', '--directory', $new -PassThru -WindowStyle Hidden
Start-Process "$app/RM Server.exe" '--hidden'
Wait-Version '0.0.1' 60 'the new app starts'
Wait-Version $version 180 'it updated itself'
Stop-Process $web.Id

if (-not (Select-String -Path "$data/logs/*.log" -Pattern "updated to $version" -Quiet)) { throw 'The update was not reported' }
$apis = Invoke-RestMethod http://127.0.0.1:5000/admin/apis -Headers @{ 'X-API-Key' = 'ci-key' }
if ($apis.data.Count -lt 1) { throw 'APIs were not kept' }
schtasks /Query /TN 'RM Server Keepalive' | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'The five-minute check is missing' }
Write-Host "OK: keys and $($apis.data.Count) APIs kept, starts with Windows"

# 4. A crash: the five-minute check brings it back.
taskkill /F /IM 'RM Server.exe' | Out-Null
schtasks /Run /TN 'RM Server Keepalive' | Out-Null
Wait-Version $version 60 'it came back after a crash'

# 5. Uninstall leaves nothing running, but keeps the APIs.
$p = Start-Process "$app/uninstall.exe" -ArgumentList '/S' -PassThru
$p.WaitForExit(60000) | Out-Null
Start-Sleep 5
if (Get-Process 'RM Server' -ErrorAction SilentlyContinue) { throw 'Still running after uninstall' }
schtasks /Query /TN 'RM Server Keepalive' 2>$null | Out-Null
if ($LASTEXITCODE -eq 0) { throw 'The five-minute check is still there after uninstall' }
if (-not (Test-Path "$data/apis.json")) { throw 'APIs were deleted by uninstall' }
Write-Host 'OK: uninstall is clean'
exit 0
