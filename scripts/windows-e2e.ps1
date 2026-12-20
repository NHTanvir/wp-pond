# Create real WordPress sites on Windows and fetch them over HTTP.
#
# "It compiled" and "the window opened" say nothing about whether a site can be
# created: that needs PHP, the database and nginx downloaded, started and
# talking to each other, and WP-CLI provisioning through them. This drives the
# CLI through exactly that for each PHP:WordPress pair given, then checks that
# every Visual C++ runtime each PHP binary imports was deployed beside it —
# the build machine has the redistributables installed, so a site starting here
# would not by itself prove a clean machine has what it needs.
#
# Usage: windows-e2e.ps1 -Cli <path to wppond.exe, the wppond-cli binary> -Cases 8.5.12:latest,5.6.40:4.9
#                        [-Switch 8.2.28:6.4]
#
# -Switch names a PHP:WordPress pair to create one more site on and then move:
# first to the newest WordPress, then to the newest PHP the app itself lists.
param(
    [Parameter(Mandatory)][string]$Cli,
    [Parameter(Mandatory)][string[]]$Cases,
    [string]$Switch
)
$ErrorActionPreference = 'Stop'
$Cli = (Resolve-Path $Cli).Path

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products * -property installationPath
$dumpbin = Get-ChildItem (Join-Path $vs 'VC\Tools\MSVC') -Recurse -Filter dumpbin.exe |
    Where-Object FullName -Match 'Hostx64\\x64' | Select-Object -First 1

function Get-Imports([string]$Pe) {
    & $dumpbin.FullName /nologo /dependents $Pe |
        ForEach-Object { $_.Trim() } |
        Where-Object { $_ -match '^[\w.-]+\.dll$' }
}

# The runtimes Windows does not ship. ucrtbase/api-ms-win-crt-* are part of
# Windows 10 and later, and msvcrt.dll has been part of Windows forever.
# An extension in ext\ resolves its imports from the directory of the exe that
# loads it, so a runtime in the root of $Dir serves ext\ as well.
function Test-RuntimesBeside([string]$Dir) {
    $missing = @()
    $pes = @(Get-ChildItem $Dir -File -Include *.exe, *.dll -Recurse -Depth 1 |
        Where-Object { $_.DirectoryName -notmatch 'Microsoft\.VC90\.CRT' } |
        # PHP 5.2's MSSQL client, used only by php_mssql, which is never enabled.
        Where-Object Name -ne 'ntwdblib.dll')
    foreach ($pe in $pes) {
        foreach ($dll in Get-Imports $pe.FullName) {
            if ($dll -notmatch '^(vcruntime|msvcp|msvcr)\d') { continue }
            $found = @($pe.DirectoryName, $Dir) | Where-Object {
                (Test-Path (Join-Path $_ $dll)) -or
                (Test-Path (Join-Path $_ "Microsoft.VC90.CRT\$dll"))
            }
            if (-not $found) { $missing += "$($pe.Name) -> $dll" }
        }
    }
    $missing | Sort-Object -Unique
}

# Run the CLI with a deadline. A command that never exits — the failure that
# once kept `create` alive for hours after the site was up — must fail this
# check, not stall the whole job until the runner gives up.
function Invoke-Cli([string[]]$CliArgs, [int]$Minutes = 20) {
    $out = New-TemporaryFile
    $err = New-TemporaryFile
    $p = Start-Process -FilePath $Cli -ArgumentList $CliArgs -NoNewWindow -PassThru `
        -RedirectStandardOutput $out.FullName -RedirectStandardError $err.FullName
    $null = $p.Handle  # keeps ExitCode readable after the process ends
    $exited = $p.WaitForExit($Minutes * 60 * 1000)
    Get-Content $out.FullName, $err.FullName | Write-Host
    if (-not $exited) {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        return "did not exit within $Minutes minutes"
    }
    if ($p.ExitCode -ne 0) { return "exit $($p.ExitCode)" }
    return $null
}

$info = & $Cli info
$data = ($info | Select-String '^data dir\s*:\s*(.+)$').Matches[0].Groups[1].Value.Trim()
Write-Host "data dir: $data"

# Fetch a site's home and login pages and say what is wrong with them, if
# anything. $Expect is text one of the two pages must contain.
function Get-SiteProblem([string]$Name, [string]$Expect) {
    $conf = Get-Content (Join-Path $data "sites\$Name\conf\nginx\site.conf") -Raw
    $port = [regex]::Match($conf, 'listen 127\.0\.0\.1:(\d+);').Groups[1].Value
    $hostHeader = @{ Host = "$Name.local" }
    try {
        $front = Invoke-WebRequest "http://127.0.0.1:$port/" -Headers $hostHeader -UseBasicParsing -TimeoutSec 60
        $login = Invoke-WebRequest "http://127.0.0.1:$port/wp-login.php" -Headers $hostHeader -UseBasicParsing -TimeoutSec 60
    } catch {
        Get-ChildItem (Join-Path $data "sites\$Name") -Recurse -Filter *.log -ErrorAction SilentlyContinue |
            ForEach-Object { Write-Host "--- $($_.FullName)"; Get-Content $_.FullName -Tail 40 }
        return "request failed: $($_.Exception.Message)"
    }
    if ($front.StatusCode -ne 200 -or $front.Content -notmatch 'wp-(content|includes)') {
        return "home page is not WordPress (status $($front.StatusCode))"
    }
    if ($login.StatusCode -ne 200 -or $login.Content -notmatch 'user_login') {
        return "wp-login.php did not render (status $($login.StatusCode))"
    }
    if ($Expect -and -not ("$($front.Content)$($login.Content)".Contains($Expect))) {
        return "neither page mentions '$Expect'"
    }
    Write-Host "served: / and /wp-login.php both 200 on port $port"
    return $null
}

# The first version a `versions` listing prints.
function Get-Newest([string]$What) {
    $listed = & $Cli versions $What --limit 1
    $first = $listed | Where-Object { $_ -match '^\s*\d+(\.\d+)+\s*$' } | Select-Object -First 1
    if ($first) { return $first.Trim() }
    Write-Host "versions $What printed: $listed"
    return $null
}

$failures = @()
$n = 0
foreach ($case in ($Cases -split ',')) {
    $php, $wp = $case.Trim() -split ':'
    $n++
    $name = "e2e$n"
    Write-Host "`n=== PHP $php + WordPress $wp ($name) ==="
    $problem = Invoke-Cli @('create', $name, '--php', $php, '--wp', $wp)
    if ($problem) {
        $failures += "PHP $php / WP ${wp}: create failed ($problem)"
        continue
    }

    $conf = Get-Content (Join-Path $data "sites\$name\conf\nginx\site.conf") -Raw
    $port = [regex]::Match($conf, 'listen 127\.0\.0\.1:(\d+);').Groups[1].Value
    $hostHeader = @{ Host = "$name.local" }
    try {
        $front = Invoke-WebRequest "http://127.0.0.1:$port/" -Headers $hostHeader -UseBasicParsing -TimeoutSec 60
        $login = Invoke-WebRequest "http://127.0.0.1:$port/wp-login.php" -Headers $hostHeader -UseBasicParsing -TimeoutSec 60
        if ($front.StatusCode -ne 200 -or $front.Content -notmatch 'wp-(content|includes)') {
            $failures += "PHP $php / WP ${wp}: home page is not WordPress (status $($front.StatusCode))"
        } elseif ($login.StatusCode -ne 200 -or $login.Content -notmatch 'user_login') {
            $failures += "PHP $php / WP ${wp}: wp-login.php did not render (status $($login.StatusCode))"
        } else {
            Write-Host "served: / and /wp-login.php both 200 on port $port"
        }
    } catch {
        $failures += "PHP $php / WP ${wp}: request failed: $($_.Exception.Message)"
        Get-ChildItem (Join-Path $data "sites\$name") -Recurse -Filter *.log -ErrorAction SilentlyContinue |
            ForEach-Object { Write-Host "--- $($_.FullName)"; Get-Content $_.FullName -Tail 40 }
    }

    $phpDir = Join-Path $data "runtimes\php\$php"
    $missing = Test-RuntimesBeside $phpDir
    if ($missing) {
        $failures += "PHP ${php}: Visual C++ runtime not deployed: $($missing -join ', ')"
    } else {
        Write-Host "PHP $php has every Visual C++ runtime it imports beside it"
    }

    $problem = Invoke-Cli @('stop', $name) 5
    if ($problem) { $failures += "stop ${name}: $problem" }
}

# Switching, not only creating. Creating takes whatever release it was given;
# switching is the path that stops a working site first, so a release the
# picker offers and the installer cannot fetch costs someone a site — and no
# job exercised it. The PHP switched to is the newest one in the app's own
# list, read from php.net as this runs, not a version written down here: the
# day php.net publishes a release this build has never heard of, under a
# toolchain name it has never seen, is the day this has to pass.
if ($Switch) {
    $php, $wp = $Switch.Trim() -split ':'
    $name = 'e2eswitch'
    Write-Host "`n=== switch: from PHP $php + WordPress $wp ($name) ==="
    $problem = Invoke-Cli @('create', $name, '--php', $php, '--wp', $wp)
    if ($problem) {
        $failures += "switch: create on PHP $php / WP ${wp} failed ($problem)"
    } else {
        # WordPress first, while still on the PHP it was created with: the
        # newest WordPress on the newest PHP is a pair the cases above already
        # serve, an old WordPress on the newest PHP is not.
        $newWp = Get-Newest 'wp'
        if (-not $newWp) {
            $failures += 'switch: the WordPress list is empty'
        } else {
            Write-Host "newest WordPress listed: $newWp"
            $problem = Invoke-Cli @('wp', $name, $newWp)
            if ($problem) {
                $failures += "switch: WordPress $wp -> $newWp failed ($problem)"
            } else {
                # Core styles are versioned with the release that serves them.
                $problem = Get-SiteProblem $name "ver=$newWp"
                if ($problem) { $failures += "switch: after WordPress ${newWp}: $problem" }
            }
        }

        $newPhp = Get-Newest 'php'
        if (-not $newPhp) {
            $failures += 'switch: the PHP list is empty'
        } else {
            Write-Host "newest PHP listed: $newPhp"
            $problem = Invoke-Cli @('php', $name, $newPhp)
            if ($problem) {
                $failures += "switch: PHP $php -> $newPhp failed ($problem)"
            } else {
                $problem = Get-SiteProblem $name
                if ($problem) { $failures += "switch: after PHP ${newPhp}: $problem" }
                $missing = Test-RuntimesBeside (Join-Path $data "runtimes\php\$newPhp")
                if ($missing) {
                    $failures += "PHP ${newPhp}: Visual C++ runtime not deployed: $($missing -join ', ')"
                }
            }
        }

        $problem = Invoke-Cli @('stop', $name) 5
        if ($problem) { $failures += "stop ${name}: $problem" }
    }
}

# The database servers, by the same rule.
Get-ChildItem (Join-Path $data 'runtimes') -Directory -ErrorAction SilentlyContinue |
    Where-Object Name -In 'mariadb', 'mysql' |
    Get-ChildItem -Directory | ForEach-Object {
        $bin = Join-Path $_.FullName 'bin'
        $missing = Test-RuntimesBeside $bin
        if ($missing) { $failures += "$($_.FullName): runtime not deployed: $($missing -join ', ')" }
        else { Write-Host "$($_.FullName) has every Visual C++ runtime it imports" }
    }

if ($failures) {
    Write-Host "`nFAILED:"
    $failures | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host "`nall $n sites created and served"
