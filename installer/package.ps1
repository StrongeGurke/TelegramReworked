# Builds dist\TelegramReworked-Setup.exe and dist\TelegramReworked-Portable.exe from a built program.
# -Exe lets the release workflow package a program that has been code-signed in the meantime.
param([string]$Exe = "target\release\TelegramReworked.exe")
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot)
$Exe = (Resolve-Path $Exe).Path
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) { choco install innosetup -y --no-progress }
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
& $iscc "/DVersion=$version" "/DExe=$Exe" installer\setup.iss
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Copy-Item $Exe dist\TelegramReworked-Portable.exe
