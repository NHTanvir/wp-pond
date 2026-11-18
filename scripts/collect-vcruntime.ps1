# Collect the Visual C++ runtimes that php.net's and MySQL's Windows builds
# link against into one directory, which the release bundle installs beside the
# app as `vcruntime\` (see crates/wppond-runtime/src/wincrt.rs for how and why
# they are deployed).
#
# Nothing here is installed on the build machine. Every file comes from a
# Microsoft redistributable: VC14x from the Visual Studio installation's own
# Redist folder, VC11 and VC9 from the official redistributable installers,
# pinned by SHA-256 and unpacked from their embedded cabinets, never run.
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

# Write out every cabinet embedded in a file. Both redistributables keep their
# payload in cabinets inside the .exe (a cabinet self-extractor for 2008, a
# WiX Burn attached container for 2012), so carving them out and handing them
# to Windows' own expand.exe unpacks them without running the installer —
# running it, even with Burn's /layout, does not reliably write the payload.
function Save-Cabinets([string]$File, [string]$Dest) {
    New-Item -ItemType Directory -Force -Path $Dest | Out-Null
    $bytes = [IO.File]::ReadAllBytes($File)
    $text = [Text.Encoding]::GetEncoding(28591).GetString($bytes)
    $n = 0
    $i = $text.IndexOf("MSCF`0`0`0`0", [StringComparison]::Ordinal)
    while ($i -ge 0) {
        $size = [BitConverter]::ToUInt32($bytes, $i + 8)
        if ($size -gt 36 -and $i + $size -le $bytes.Length) {
            $cab = Join-Path $Dest "embedded$n.cab"
            $fs = [IO.File]::Create($cab)
            try { $fs.Write($bytes, $i, [int]$size) } finally { $fs.Dispose() }
            $n++
            $i = $text.IndexOf("MSCF`0`0`0`0", $i + [int]$size, [StringComparison]::Ordinal)
        } else {
            $i = $text.IndexOf("MSCF`0`0`0`0", $i + 4, [StringComparison]::Ordinal)
        }
    }
    if ($n -eq 0) { throw "no cabinet found in $File" }
}

# Expand every cabinet under $Root, then any cabinet that produced, until
# nothing new appears: the 2012 container holds the MSIs' own cabinets.
function Expand-All([string]$Root) {
    $done = @{}
    do {
        $new = @(Get-ChildItem $Root -Recurse -File | Where-Object {
            -not $done[$_.FullName] -and $_.Length -gt 36 -and
            [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($_.FullName)[0..3]) -eq 'MSCF'
        })
        foreach ($c in $new) {
            $done[$c.FullName] = $true
            $dir = "$($c.FullName).x"
            New-Item -ItemType Directory -Force -Path $dir | Out-Null
            # A stray "MSCF" in machine code is not a cabinet; whatever is
            # really needed is checked for by name afterwards.
            # expand.exe refuses the 2008 self-extractor's cabinet, which 7-Zip
            # (on every Windows runner) reads; either one is enough.
            & expand.exe -F:* $c.FullName $dir | Out-Null
            if ($LASTEXITCODE -ne 0) {
                & (Join-Path $env:ProgramFiles '7-Zip\7z.exe') x -y "-o$dir" $c.FullName | Out-Null
                if ($LASTEXITCODE -ne 0) { Write-Host "not a usable cabinet: $($c.FullName)" }
            }
        }
    } while ($new.Count -gt 0)
}

# Pick a DLL by what it says it is rather than by its name in the cabinet,
# which is an internal key (F_CENTRAL_msvcr110_x64, …), and take the newest
# build when there are several.
function Find-Dll([string]$Root, [string]$Name) {
    $f = Get-ChildItem $Root -Recurse -File | Where-Object {
        $_.VersionInfo.OriginalFilename -and
        $_.VersionInfo.OriginalFilename.Trim() -ieq $Name
    } | Sort-Object { [version]($_.VersionInfo.FileVersionRaw) } | Select-Object -Last 1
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
$x11 = Join-Path $work 'vc11'
Save-Cabinets $exe $x11
Expand-All $x11
foreach ($n in 'msvcr110.dll', 'msvcp110.dll') {
    Copy-Item (Find-Dll $x11 $n).FullName (Join-Path $Out $n)
}
Write-Host 'VC11 from the Visual C++ 2012 Update 4 redistributable'

# --- VC9 (PHP 5.3, 5.4; php.net built those for x86 only) ---------------------
if ($Arch -eq 'x86') {
    $exe = Join-Path $work 'vcredist2008.exe'
    Get-Pinned 'https://download.microsoft.com/download/5/D/8/5D8C65CB-C849-4025-8E95-C3966CAFD8AE/vcredist_x86.exe' `
        '8742bcbf24ef328a72d2a27b693cc7071e38d3bb4b9b44dec42aa3d2c8d61d92' $exe
    $x9 = Join-Path $work 'vc9'
    Save-Cabinets $exe $x9
    Expand-All $x9

    # VC9 binaries bind the CRT through an embedded manifest, so the DLLs are
    # useless loose: they must be a private assembly — a folder named after
    # the assembly, holding its manifest. php.net's builds ask for the RTM
    # version, 9.0.21022.8, and a private assembly is matched on the exact
    # version (publisher policy only redirects shared WinSxS assemblies), so
    # the manifest declares that version over the binary-compatible SP1 files.
    $asm = New-Item -ItemType Directory -Force -Path (Join-Path $Out 'Microsoft.VC90.CRT')
    foreach ($n in 'msvcr90.dll', 'msvcp90.dll') {
        Copy-Item (Find-Dll $x9 $n).FullName (Join-Path $asm.FullName $n)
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
