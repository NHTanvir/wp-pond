# Collect the Visual C++ runtimes that php.net's and MySQL's Windows builds
# link against into one directory, which the release bundle installs beside the
# app as `vcruntime\` (see crates/wppond-runtime/src/wincrt.rs for how and why
# they are deployed).
#
# Nothing here is installed on the build machine. Every file comes from a
# Microsoft redistributable: VC14x from the Visual Studio installation's own
# Redist folder, VC11 and VC9 from the official redistributable installers,
# pinned by SHA-256 and unpacked with an administrative install, which only
# extracts files.
#
# Usage: collect-vcruntime.ps1 -Arch x64|x86 -Out <dir>
param(
    [Parameter(Mandatory)][ValidateSet('x64', 'x86')][string]$Arch,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'

$Out = (New-Item -ItemType Directory -Force -Path $Out).FullName
$work = Join-Path ([IO.Path]::GetTempPath()) "wppond-vcruntime-$Arch"
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $work | Out-Null

function Get-Pinned([string]$Url, [string]$Sha256, [string]$Dest) {
    Invoke-WebRequest -Uri $Url -OutFile $Dest -UseBasicParsing
    $got = (Get-FileHash -Algorithm SHA256 $Dest).Hash.ToLower()
    if ($got -ne $Sha256) { throw "checksum mismatch for $Url`n expected $Sha256`n got      $got" }
}

# An administrative install lays the package's files out under TARGETDIR
# without registering or installing anything.
function Expand-Msi([string]$Msi, [string]$Dest) {
    $p = Start-Process msiexec.exe -ArgumentList '/a', "`"$Msi`"", '/qn', "TARGETDIR=`"$Dest`"" -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "msiexec /a $Msi failed with $($p.ExitCode)" }
}

function Find-One([string]$Root, [string]$Name) {
    $f = Get-ChildItem -Path $Root -Recurse -File -Filter $Name | Select-Object -First 1
    if (-not $f) { throw "$Name not found under $Root" }
    $f
}

# --- VC14x (PHP 7.0 - 8.x, MySQL) -------------------------------------------
# 14.x is one binary-compatible family, so the newest runtime serves VC14, VC15,
# vs16 and vs17 builds alike, and vs17 builds need a 14.3x one.
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products * -property installationPath
$redist = Get-ChildItem (Join-Path $vs 'VC\Redist\MSVC') -Directory |
    Where-Object Name -Match '^\d' | Sort-Object { [version]$_.Name } | Select-Object -Last 1
$crt = Get-ChildItem (Join-Path $redist.FullName $Arch) -Directory -Filter 'Microsoft.VC14*.CRT' |
    Select-Object -First 1
if (-not $crt) { throw "no Microsoft.VC14*.CRT under $($redist.FullName)\$Arch" }
Copy-Item (Join-Path $crt.FullName 'vcruntime140*.dll') $Out
Copy-Item (Join-Path $crt.FullName 'msvcp140*.dll') $Out
Write-Host "VC14x from $($crt.FullName)"

# --- VC11 (PHP 5.5, 5.6) — Visual C++ 2012 Update 4 ---------------------------
$vc11 = @{
    x64 = @{ url = 'https://download.microsoft.com/download/1/6/B/16B06F60-3B20-4FF2-B699-5E9B7962F9AE/VSU_4/vcredist_x64.exe'
             sha = '681be3e5ba9fd3da02c09d7e565adfa078640ed66a0d58583efad2c1e3cc4064' }
    x86 = @{ url = 'https://download.microsoft.com/download/1/6/B/16B06F60-3B20-4FF2-B699-5E9B7962F9AE/VSU_4/vcredist_x86.exe'
             sha = 'b924ad8062eaf4e70437c8be50fa612162795ff0839479546ce907ffa8d6e386' }
}[$Arch]
$exe = Join-Path $work 'vcredist2012.exe'
Get-Pinned $vc11.url $vc11.sha $exe
# A WiX Burn bundle: /layout writes its embedded MSIs out without running them.
$layout = Join-Path $work 'vc11-layout'
$p = Start-Process $exe -ArgumentList '/layout', "`"$layout`"", '/quiet', '/norestart' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "vcredist 2012 /layout failed with $($p.ExitCode)" }
$msi = Get-ChildItem $layout -Recurse -Filter 'vc_runtimeMinimum_*.msi' | Select-Object -First 1
if (-not $msi) { throw "no vc_runtimeMinimum MSI in the 2012 layout" }
$x11 = Join-Path $work 'vc11'
Expand-Msi $msi.FullName $x11
foreach ($n in 'msvcr110.dll', 'msvcp110.dll') { Copy-Item (Find-One $x11 $n).FullName $Out }
Write-Host 'VC11 from the Visual C++ 2012 Update 4 redistributable'

# --- VC9 (PHP 5.3, 5.4; php.net built those for x86 only) ---------------------
if ($Arch -eq 'x86') {
    $exe = Join-Path $work 'vcredist2008.exe'
    Get-Pinned 'https://download.microsoft.com/download/5/D/8/5D8C65CB-C849-4025-8E95-C3966CAFD8AE/vcredist_x86.exe' `
        '8742bcbf24ef328a72d2a27b693cc7071e38d3bb4b9b44dec42aa3d2c8d61d92' $exe
    # A cabinet self-extractor around vc_red.msi.
    $sfx = Join-Path $work 'vc9-sfx'
    & (Join-Path $env:ProgramFiles '7-Zip\7z.exe') x -y "-o$sfx" $exe | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "7z could not unpack the 2008 redistributable" }
    $x9 = Join-Path $work 'vc9'
    Expand-Msi (Find-One $sfx 'vc_red.msi').FullName $x9

    # VC9 binaries bind the CRT through an embedded manifest, so the DLLs are
    # useless loose: they must be a private assembly — a folder named after
    # the assembly, holding its manifest. php.net's builds ask for the RTM
    # version, 9.0.21022.8, and a private assembly is matched on the exact
    # version (publisher policy only redirects shared WinSxS assemblies), so
    # the manifest declares that version over the binary-compatible SP1 files.
    $asm = New-Item -ItemType Directory -Force -Path (Join-Path $Out 'Microsoft.VC90.CRT')
    foreach ($n in 'msvcr90.dll', 'msvcp90.dll') {
        Copy-Item (Find-One $x9 $n).FullName $asm.FullName
    }
    @'
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <noInheritable/>
  <assemblyIdentity type="win32" name="Microsoft.VC90.CRT" version="9.0.21022.8" processorArchitecture="x86" publicKeyToken="1fc8b3b9a1e18e3b"/>
  <file name="msvcr90.dll"/>
  <file name="msvcp90.dll"/>
</assembly>
'@ | Set-Content -Encoding UTF8 (Join-Path $asm.FullName 'Microsoft.VC90.CRT.manifest')
    Write-Host 'VC9 private assembly from the Visual C++ 2008 SP1 redistributable'
}

Get-ChildItem -Recurse $Out | Select-Object Length, FullName | Format-Table -AutoSize
