# Fails unless the file carries an Authenticode signature. A production signature also has to be
# trusted by Windows. Test certificates are not, so for them presence and integrity are enough.
param([Parameter(Mandatory)][string]$File, [switch]$Production)
$ErrorActionPreference = "Stop"
$s = Get-AuthenticodeSignature $File
"$File`: $($s.Status), $($s.SignerCertificate.Subject)"
if (-not $s.SignerCertificate -or $s.Status -in "NotSigned", "HashMismatch") { throw "$File is not signed properly" }
if ($Production -and $s.Status -ne "Valid") { throw "$File`: $($s.StatusMessage)" }
