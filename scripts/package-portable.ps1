# Build the portable Windows archive from the app this job installed and tested.
#
# The app on its own is not enough. php.net's PHP builds and MySQL link Visual
# C++ runtimes that Windows does not ship, and the app deploys them beside each
# runtime from a `vcruntime\` folder next to itself (wincrt.rs). An archive
# without that folder starts, shows its window, and then cannot run PHP on any
# machine that never installed the redistributables — which is exactly how the
# archives assembled by hand from the two executables failed.
#
# So nothing is taken from the build tree. Every file comes from -From, the
# directory the installer wrote and the job already checked and launched: the
# same executables (signed, when signing is configured) and the same runtimes.
# The finished archive is then read back and compared with that directory, so
# what is uploaded is proven to be what was tested rather than assumed to be.
#
# Usage: package-portable.ps1 -Arch x64|x86 -From <installed app dir>
#          -Version 0.1.0 -Out <dir>
param(
    [Parameter(Mandatory)][ValidateSet('x64', 'x86')][string]$Arch,
    [Parameter(Mandatory)][string]$From,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'

$From = (Resolve-Path $From).Path
$root = Split-Path $PSScriptRoot -Parent
$name = "wp-pond-$Version-windows-$Arch"
$work = Join-Path ([IO.Path]::GetTempPath()) "wppond-portable-$Arch"
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
$stage = New-Item -ItemType Directory -Force -Path (Join-Path $work $name)

# The runtimes each width needs, as wincrt.rs tabulates them. Checked in the
# source before anything is copied: a missing one is a broken install, and
# packaging it anyway is the failure this script exists to prevent.
$runtimes = @('vcruntime140.dll', 'msvcp140.dll', 'msvcr110.dll', 'msvcp110.dll')
if ($Arch -eq 'x64') {
    $runtimes += 'vcruntime140_1.dll'
} else {
    # php.net built 5.3 and 5.4 with VC9, for x86 only.
    $runtimes += 'Microsoft.VC90.CRT\msvcr90.dll', 'Microsoft.VC90.CRT\Microsoft.VC90.CRT.manifest'
}
foreach ($f in @('wppond-app.exe', 'wppond-helper.exe') + ($runtimes | ForEach-Object { "vcruntime\$_" })) {
    if (-not (Test-Path (Join-Path $From $f) -PathType Leaf)) {
        throw "$f is missing from $From, so the archive would not run PHP or MySQL on a clean machine"
    }
}

Copy-Item (Join-Path $From 'wppond-app.exe') $stage.FullName
Copy-Item (Join-Path $From 'wppond-helper.exe') $stage.FullName
Copy-Item -Recurse (Join-Path $From 'vcruntime') (Join-Path $stage.FullName 'vcruntime')
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $stage.FullName 'LICENSE.txt')
Copy-Item (Join-Path $root 'THIRD-PARTY-NOTICES.txt') $stage.FullName

# The 32-bit build is the one for 32-bit Windows 10; Windows 11 has no 32-bit
# edition, so saying "Windows 10 or 11, 32-bit" would describe a system that
# does not exist.
$system = if ($Arch -eq 'x64') {
    'Windows 10 or Windows 11, 64-bit.'
} else {
    @'
Windows 10, 32-bit. It also runs on 64-bit Windows 10 and 11, where the
  64-bit archive is the better choice: 32-bit database servers stop at
  MariaDB 10.1.48 and MySQL 5.7.44.
'@.Trim()
}
$bits = if ($Arch -eq 'x64') { '64-bit' } else { '32-bit' }
@"
WP Pond $Version - Windows $bits (portable)
https://github.com/NHTanvir/wp-pond

REQUIREMENTS
  $system

  The Microsoft Edge WebView2 Runtime, which draws the window. Windows 11
  includes it, and most Windows 10 PCs already have it through Microsoft
  Edge. If WP Pond does not open, install the "Evergreen Bootstrapper" from
  https://developer.microsoft.com/microsoft-edge/webview2/ and start it
  again. The WP Pond installer does this step for you; this archive cannot.

CONTENTS
  wppond-app.exe      the WP Pond desktop app
  wppond-helper.exe   the helper that edits the hosts file, trusts the local
                      certificate authority and grants ports 80 and 443
  vcruntime\          Microsoft Visual C++ runtimes that PHP and MySQL need
  LICENSE.txt, THIRD-PARTY-NOTICES.txt

GETTING STARTED
  Extract the whole folder, then run wppond-app.exe from inside it.

  Keep wppond-helper.exe and the vcruntime folder beside wppond-app.exe.
  Without vcruntime, PHP and MySQL cannot start on a PC that has no Visual
  C++ redistributable installed. Windows asks for permission (UAC) when the
  helper changes the hosts file or the certificate store.

  PHP, MariaDB or MySQL, nginx and WP-CLI are downloaded the first time a
  site needs them, so the first site needs an internet connection.

  Sites and downloaded runtimes are kept in your user profile
  (%APPDATA%\codexpert\wppond), not in this folder: deleting the folder
  removes the app and leaves your sites in place.
"@ | Set-Content -Encoding UTF8 (Join-Path $stage.FullName 'README.txt')

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$zip = Join-Path (Resolve-Path $Out).Path "$name.zip"
Remove-Item -Force $zip -ErrorAction SilentlyContinue
Compress-Archive -Path $stage.FullName -DestinationPath $zip -CompressionLevel Optimal

# Read the archive back. Whatever a later step uploads is this file, so this
# file — not the staging directory it was made from — is what gets compared
# with the installed app, byte for byte.
$check = Join-Path $work 'readback'
Expand-Archive -Path $zip -DestinationPath $check
$unpacked = Join-Path $check $name
$expected = @('wppond-app.exe', 'wppond-helper.exe') +
    (Get-ChildItem (Join-Path $From 'vcruntime') -Recurse -File |
        ForEach-Object { $_.FullName.Substring($From.Length).TrimStart('\') })
foreach ($f in $expected) {
    $packed = Join-Path $unpacked $f
    if (-not (Test-Path $packed -PathType Leaf)) { throw "$f did not make it into $zip" }
    $a = (Get-FileHash -Algorithm SHA256 (Join-Path $From $f)).Hash
    $b = (Get-FileHash -Algorithm SHA256 $packed).Hash
    if ($a -ne $b) { throw "$f in $zip is not the file that was installed and tested" }
}
foreach ($f in 'README.txt', 'LICENSE.txt', 'THIRD-PARTY-NOTICES.txt') {
    if (-not (Test-Path (Join-Path $unpacked $f) -PathType Leaf)) { throw "$f did not make it into $zip" }
}
Write-Host "$($expected.Count) executables and runtime files in the archive match the installed app"
Get-ChildItem -Recurse $unpacked | Select-Object Length, FullName | Format-Table -AutoSize
Get-Item $zip | Select-Object Length, FullName | Format-Table -AutoSize
