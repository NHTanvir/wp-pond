# Build the portable Windows archive from the very binaries CI tested.
#
# The app on its own is not enough: php.net's PHP builds and MySQL link against
# Visual C++ runtimes Windows does not ship, and the app deploys them beside
# each runtime from a `vcruntime\` folder next to itself (wincrt.rs). An archive
# without that folder starts, then fails to run PHP on any machine that lacks
# the redistributables — which is how the hand-made archives shipped.
#
# Usage: package-portable.ps1 -Arch x64|x86 -App <wppond-app.exe>
#          -Helper <wppond-helper.exe> -Vcruntime <dir> -Version 0.1.0 -Out <dir>
param(
    [Parameter(Mandatory)][ValidateSet('x64', 'x86')][string]$Arch,
    [Parameter(Mandatory)][string]$App,
    [Parameter(Mandatory)][string]$Helper,
    [Parameter(Mandatory)][string]$Vcruntime,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'

$name = "wp-pond-$Version-windows-$Arch"
$stage = Join-Path ([IO.Path]::GetTempPath()) $name
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $stage | Out-Null

Copy-Item $App (Join-Path $stage 'wppond-app.exe')
Copy-Item $Helper (Join-Path $stage 'wppond-helper.exe')
Copy-Item -Recurse $Vcruntime (Join-Path $stage 'vcruntime')
$root = Split-Path $PSScriptRoot -Parent
Copy-Item (Join-Path $root 'LICENSE') $stage
Copy-Item (Join-Path $root 'THIRD-PARTY-NOTICES.txt') $stage

# Refuse to package an archive that would fail the way the old ones did.
$need = @('vcruntime140.dll', 'msvcp140.dll', 'msvcr110.dll', 'msvcp110.dll')
if ($Arch -eq 'x64') { $need += 'vcruntime140_1.dll' }
else { $need += 'Microsoft.VC90.CRT\Microsoft.VC90.CRT.manifest' }
foreach ($f in $need) {
    if (-not (Test-Path (Join-Path $stage "vcruntime\$f"))) { throw "vcruntime\$f is missing" }
}

$bits = if ($Arch -eq 'x64') { '64-bit' } else { '32-bit' }
@"
WP Pond $Version - Windows $bits (portable)

REQUIREMENTS
  Windows 10 or 11, $bits. The Microsoft Edge WebView2 runtime is
  required; the installer fetches it automatically, and this portable archive
  expects it to be present (Windows 11 ships it, and most Windows 10 machines
  already have it through Edge).

CONTENTS
  wppond-app.exe      the WP Pond desktop app
  wppond-helper.exe   privileged helper (hosts file, CA trust, port grant)
  vcruntime\          Visual C++ runtimes that PHP and MySQL need

GETTING STARTED
  Extract the whole folder and run wppond-app.exe.

  Keep wppond-helper.exe and the vcruntime folder next to wppond-app.exe.
  Without vcruntime, PHP cannot start on a PC that lacks the Visual C++
  redistributables. Actions that need administrator rights are brokered
  through the helper, and Windows will prompt you.

  PHP, MariaDB/MySQL, nginx and WP-CLI are downloaded on demand the first
  time a site needs them.
"@ | Set-Content -Encoding UTF8 (Join-Path $stage 'README.txt')

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$zip = Join-Path (Resolve-Path $Out) "$name.zip"
Remove-Item -Force $zip -ErrorAction SilentlyContinue
Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal
Get-Item $zip | Select-Object Length, FullName | Format-Table -AutoSize
