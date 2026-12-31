# Runs on a throwaway GitHub Windows machine. Do not run on a PC that uses RM Server.
$ErrorActionPreference = 'Stop'
# Show the reason on the run page itself, not only inside the log
trap { Write-Host "::error::$_"; exit 1 }
if (-not $env:GITHUB_ACTIONS) { throw 'Only for GitHub Actions' }

$setup = (Get-ChildItem dist/RM-Server-Setup-*.exe | Select-Object -First 1).FullName
$version = (Get-Content package.json | ConvertFrom-Json).version
$data = Join-Path $env:APPDATA 'RM Server'
$app = Join-Path $env:LOCALAPPDATA 'Programs/RM Server'

function Wait-Healthy($what) {
  for ($i = 0; $i -lt 60; $i++) {
    try {
      $h = Invoke-RestMethod http://127.0.0.1:5000/health -TimeoutSec 3
      if ($h.version -ne $version) { throw "wrong version $($h.version)" }
      Write-Host "OK: $what (version $($h.version), pid $($h.pid))"
      return $h
    } catch { Start-Sleep 1 }
  }
  Get-ChildItem "$data/logs" -Filter *.log -ErrorAction SilentlyContinue | Get-Content -Tail 40
  throw "FAILED: $what"
}

function Install($arguments) {
  $p = Start-Process $setup -ArgumentList $arguments -PassThru
  if (-not $p.WaitForExit(180000)) { throw 'Installer did not finish' }
  if ($p.ExitCode -ne 0) { throw "Installer exit code $($p.ExitCode)" }
}

# 1. Fresh silent install. More than once, as on a new PC each time: 2.1.0 crashed here in 5 of 8 tries.
foreach ($i in 1..6) {
  Remove-Item 'HKCU:\Software\724f1d80-0d28-513e-945c-287a10115c1b' -Recurse -Force -ErrorAction SilentlyContinue
  Install '/S'
}
Write-Host '::notice::6 fresh installs without a crash'
if (-not (Test-Path "$app/RM Server.exe")) { throw "App not found in $app" }
if (Test-Path "$app/resources/.env") { throw 'Keys are inside the installed app' }

# 2. Look like a 1.x PC: keys inside the install folder, app running
"PORT=5000`nRM_API_KEY=ci-key`nYONOLIGHT_API_URL=http://127.0.0.1:9/`nYONOLIGHT_API_KEY=ci-yono" |
  Set-Content "$app/resources/.env" -Encoding ascii
Start-Process "$app/RM Server.exe" '--hidden'
$before = Wait-Healthy 'app starts'
Remove-Item "$data/.env" -Force   # only the old location is left

# 3. The same arguments automatic update uses. The app must be replaced and come back by itself.
Install '--updated /S --force-run'
$after = Wait-Healthy 'app came back by itself after an update'
if ($after.pid -eq $before.pid) { throw 'The old app was never stopped' }
if (-not (Select-String -Path "$data/.env" -Pattern 'RM_API_KEY=ci-key' -Quiet)) { throw 'Keys were not kept' }
$apis = Invoke-RestMethod http://127.0.0.1:5000/admin/apis -Headers @{ 'X-API-Key' = 'ci-key' }
if ($apis.data.Count -lt 1) { throw 'APIs were not kept' }
Write-Host "OK: keys and $($apis.data.Count) APIs kept"

taskkill /F /IM 'RM Server.exe' | Out-Null
exit 0
