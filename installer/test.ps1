# The way the app updates itself: over a running copy, silently, and then it has to run again.
# Installs and removes the program for the current user. Meant for CI.
param([string]$Setup = "dist\TelegramReworked-Setup.exe")
$ErrorActionPreference = "Stop"
$app = "$env:LOCALAPPDATA\Programs\TelegramReworked"
function Install {
  $p = Start-Process $Setup "/SILENT /SUPPRESSMSGBOXES /NORESTART /relaunch=1" -PassThru
  if (-not $p.WaitForExit(120000) -or $p.ExitCode) { throw "Setup failed: $($p.ExitCode)" }
  Start-Sleep 5
  $run = @(Get-Process TelegramReworked -ErrorAction Ignore)
  if ($run.Count -ne 1) { throw "$($run.Count) copies are running" }
  $run[0].Id
}
$first = Install
$second = Install
if ($first -eq $second) { throw "The old copy kept running" }
foreach ($f in "LICENSE.txt", "THIRD-PARTY.txt", "PRIVACY.txt") { if (-not (Test-Path "$app\$f")) { throw "$f is missing" } }
$p = Start-Process "$app\unins000.exe" "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART" -PassThru
$p.WaitForExit()
for ($i = 0; $i -lt 30 -and (Test-Path "$app\TelegramReworked.exe"); $i++) { Start-Sleep 1 }
if (Test-Path "$app\TelegramReworked.exe") { throw "Still installed" }
if (Test-Path "$env:APPDATA\TelegramReworked") { throw "Data left behind" }
"Installed, updated from $first to $second, uninstalled"
