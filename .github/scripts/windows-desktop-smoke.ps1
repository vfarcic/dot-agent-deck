# Installs, uses, reinstalls and uninstalls the DOT Deck installer on a Windows
# runner, and checks what each step leaves (PRD #2829). `ci.yml`'s
# `build-windows-desktop` runs it;
# docs/develop/desktop-gui-packaging.md ("The Windows installer") says what the
# installer promises.
#
#   pwsh .github/scripts/windows-desktop-smoke.ps1 -Installer <exe> -Version <v>
#
# It installs into the account it runs in and refuses to run outside GitHub
# Actions, where that account is somebody's own.
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $Version
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'This script installs and removes DOT Deck in the current account. It runs on a GitHub-hosted runner only.'
}

$name = 'DOT Deck'
$dir = Join-Path $env:LOCALAPPDATA $name
$app = Join-Path $dir 'dot-agent-deck-desktop.exe'
$cli = Join-Path $dir 'dot-agent-deck.exe'
$uninstaller = Join-Path $dir 'uninstall.exe'
$uninstallKey = "Software\Microsoft\Windows\CurrentVersion\Uninstall\$name"
$runOnce = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\RunOnce'
$runOnceValue = 'DOT Deck uninstall'
$shortcuts = @(
    (Join-Path ([Environment]::GetFolderPath('Programs')) "$name.lnk"),
    (Join-Path ([Environment]::GetFolderPath('Desktop')) "$name.lnk")
)
$system32 = [Environment]::SystemDirectory
$port = 9333
# The runner's account is elevated, and WebView2 ignores the environment
# variable for its browser's arguments in an elevated app. It reads this key.
$webviewArguments = 'HKLM:\Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments'

function Step([string] $text) { Write-Host "`n== $text" }

# A failed check is reported and the rest still runs, since a run takes long. What
# the next steps cannot do without throws.
$failed = [System.Collections.Generic.List[string]]::new()
function Check([bool] $condition, [string] $text) {
    if (-not $condition) { $failed.Add($text) }
    Write-Host "   $(if ($condition) { 'ok' } else { 'FAILED' }): $text"
}

# Runs $condition until it holds, for at most $seconds.
function WaitFor([string] $text, [scriptblock] $condition, [int] $seconds = 60) {
    $end = (Get-Date).AddSeconds($seconds)
    while (-not (& $condition)) {
        if ((Get-Date) -gt $end) {
            Check $false "$text (not after $seconds s)"
            return
        }
        Start-Sleep -Milliseconds 300
    }
    Check $true $text
}

# An installer or uninstaller that hangs (a dialog nobody sees) must fail here
# and not at the job's own limit.
function RunSetup([string] $file, [string[]] $arguments) {
    $process = Start-Process -FilePath (Resolve-Path -LiteralPath $file) -ArgumentList $arguments -PassThru
    if (-not $process.WaitForExit(180000)) {
        $process.Kill()
        throw "FAILED: $file $arguments did not end within three minutes"
    }
    Check ($process.ExitCode -eq 0) "$(Split-Path -Leaf $file) $arguments exits 0 (got $($process.ExitCode))"
}

function Asides { @(Get-ChildItem -LiteralPath $dir -Filter 'dot-agent-deck.old-*.exe' -ErrorAction SilentlyContinue) }

# What is in the folder, and the file the daemon runs from under its name now.
function Show($daemon) {
    Get-ChildItem -LiteralPath $dir -ErrorAction SilentlyContinue |
        ForEach-Object { Write-Host "   $($_.CreationTime.ToString('HH:mm:ss.fff')) $($_.Length) $($_.Name)" }
    Get-CimInstance Win32_Process -Filter "ProcessId = $($daemon.Id)" |
        ForEach-Object { Write-Host "   the daemon runs from $($_.ExecutablePath)" }
}

function RunOnceCommand {
    $key = Get-Item -LiteralPath $runOnce -ErrorAction SilentlyContinue
    if ($key) { $key.GetValue($runOnceValue) }
}

function Alive($process) {
    $process.Refresh()
    -not $process.HasExited
}

function CheckInstalled {
    foreach ($file in $app, $cli, $uninstaller) {
        Check (Test-Path -LiteralPath $file) "$file is there"
    }
    $reported = & $cli --version
    Check ($reported -ceq "dot-agent-deck $Version") "the bundled CLI reports '$reported'"
    $info = (Get-Item -LiteralPath $app).VersionInfo
    Check ($info.ProductName -ceq $name) "the app's product name is '$($info.ProductName)'"
    Check ($info.ProductVersion -ceq $Version) "the app's product version is '$($info.ProductVersion)'"

    $key = Get-ItemProperty -LiteralPath "HKCU:\$uninstallKey"
    Check ($key.DisplayName -ceq $name) "the uninstall entry is named '$($key.DisplayName)'"
    Check ($key.DisplayVersion -ceq $Version) "the uninstall entry's version is '$($key.DisplayVersion)'"
    Write-Host "   the uninstall entry's publisher is '$($key.Publisher)'"
    foreach ($machine in "HKLM:\$uninstallKey", "HKLM:\$($uninstallKey -replace '^Software', 'Software\WOW6432Node')") {
        Check (-not (Test-Path -LiteralPath $machine)) "nothing is registered for the whole machine at $machine"
    }

    $shell = New-Object -ComObject WScript.Shell
    foreach ($link in $shortcuts) {
        Check (Test-Path -LiteralPath $link) "$link is there"
        $target = $shell.CreateShortcut($link).TargetPath
        Check ($target -eq $app) "it opens $target"
    }
    Check (@(Get-ChildItem -LiteralPath $dir -Filter '*.dll').Count -eq 0) 'the folder needs no DLL beside the programs'
}

# Starts the installed app as a user's desktop would, with nothing on PATH but
# Windows' own programs, and has it start its daemon through its own button.
# Returns the app and the daemon.
#
# The daemon links its program under the agents' names, and Windows then deletes
# the program's own name although it runs. Every daemon here has to be such a
# one, and a daemon makes no new links while there are any of the same version.
function StartDaemonFromApp {
    $links = Join-Path $env:LOCALAPPDATA 'dot-agent-deck\telemetry\bin'
    Remove-Item -LiteralPath $links -Recurse -Force -ErrorAction SilentlyContinue
    $set = @{
        PATH                              = $system32
        # The runner's checkout has no part in finding the CLI.
        DOT_AGENT_DECK_BINARY             = $null
        DAD_VERSION                       = $null
        # A daemon without agents ends itself after a while otherwise.
        DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS = '0'
    }
    $process = Start-Process -FilePath $app -WorkingDirectory $env:USERPROFILE -Environment $set -PassThru
    & node (Join-Path $PSScriptRoot 'windows-desktop-start-daemon.mjs') $port | Out-Host
    if ($LASTEXITCODE -ne 0) {
        Write-Host "   the app $(if (Alive $process) { 'is still running' } else { "ended with $($process.ExitCode)" })"
        Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe' OR Name LIKE 'dot-agent-deck%'" |
            ForEach-Object { Write-Host "   $($_.ProcessId) $($_.CommandLine)" }
        throw 'FAILED: the app did not start its daemon'
    }
    Check (Alive $process) 'the app is running'
    $found = @(Get-CimInstance Win32_Process -Filter "Name = 'dot-agent-deck.exe'")
    Check ($found.Count -eq 1) "one dot-agent-deck.exe is running (found $($found.Count))"
    Check ($found[0].ExecutablePath -eq $cli) "the daemon runs from $($found[0].ExecutablePath)"
    Check ($found[0].CommandLine -match 'daemon serve') "it is the daemon: $($found[0].CommandLine)"
    WaitFor 'the daemon linked its program under other names' { @(fsutil hardlink list $cli).Count -gt 1 }
    $process, (Get-Process -Id $found[0].ProcessId)
}

# Closes the app as its window's own close button does.
function CloseApp($process) {
    $process.Refresh()
    [void] $process.CloseMainWindow()
    if (-not $process.WaitForExit(20000)) {
        Write-Host '   the window did not close; ending the app'
        $process.Kill()
        $process.WaitForExit()
    }
}

Step 'Install'
Check (-not (Test-Path -LiteralPath $dir)) "$dir is not there yet"
RunSetup $Installer '/S'
CheckInstalled

Step 'Start the daemon from the installed app'
New-Item -Path $webviewArguments -Force | Out-Null
Set-ItemProperty -LiteralPath $webviewArguments -Name (Split-Path -Leaf $app) -Value "--remote-debugging-port=$port"
$running, $daemon = StartDaemonFromApp

Step 'Install over the copy the daemon runs from'
CloseApp $running
Check (Alive $daemon) 'the daemon outlives the app'
RunSetup $Installer '/S'
Check (Alive $daemon) "the daemon (pid $($daemon.Id)) is still running"
Show $daemon
CheckInstalled
$aside = @(Asides | ForEach-Object Name)
Check ($aside.Count -eq 1) "the running program was set aside: $aside"
Check ("$aside" -cmatch '^dot-agent-deck\.old-[0-9a-f]{16}\.exe$') 'under the name src/self_upgrade/replace_running.rs sweeps'

Step 'Stop that daemon and start the next one'
& $cli daemon stop | Out-Host
Check ($LASTEXITCODE -eq 0) 'daemon stop from the new copy exits 0'
WaitFor 'the old daemon is gone' { -not (Alive $daemon) }
$running, $daemon = StartDaemonFromApp
WaitFor 'the new daemon removed the file that was set aside' { @(Asides).Count -eq 0 }

Step 'Uninstall while the daemon runs'
CloseApp $running
RunSetup $uninstaller '/S'
WaitFor 'the app is gone' { -not (Test-Path -LiteralPath $app) }
WaitFor 'the uninstaller is gone' { -not (Test-Path -LiteralPath $uninstaller) }
WaitFor 'the clean-up at the next sign-in is registered' { RunOnceCommand }
Check (Alive $daemon) "the daemon (pid $($daemon.Id)) is still running"
Check (Test-Path -LiteralPath $cli) 'and still has its program, which its agents run too'
Check (-not (Test-Path -LiteralPath "HKCU:\$uninstallKey")) 'the uninstall entry is gone'
foreach ($link in $shortcuts) { Check (-not (Test-Path -LiteralPath $link)) "$link is gone" }

Step 'Install again before the next sign-in'
$cleanUp = RunOnceCommand
Write-Host "   $cleanUp"
RunSetup $Installer '/S'
Check (Alive $daemon) "the daemon (pid $($daemon.Id)) is still running"
CheckInstalled
Check (-not (RunOnceCommand)) 'the clean-up is no longer registered'
$arguments = $cleanUp -replace '^cmd\.exe ', ''
Start-Process -FilePath (Join-Path $system32 'cmd.exe') -ArgumentList $arguments -WindowStyle Hidden -Wait
CheckInstalled

Step 'Uninstall, stop the daemon and sign in again'
RunSetup $uninstaller '/S'
WaitFor 'the clean-up at the next sign-in is registered' { RunOnceCommand }
Check (@(Asides).Count -eq 1) 'the daemon still has its program, which an install set aside'
Check (Test-Path -LiteralPath $cli) 'and its agents still have the one they run'
$cleanUp = RunOnceCommand
& $cli daemon stop | Out-Host
Check ($LASTEXITCODE -eq 0) 'daemon stop from what is left exits 0'
WaitFor 'the daemon is gone' { -not (Alive $daemon) }
$arguments = $cleanUp -replace '^cmd\.exe ', ''
Start-Process -FilePath (Join-Path $system32 'cmd.exe') -ArgumentList $arguments -WindowStyle Hidden -Wait
WaitFor "$dir is gone" { -not (Test-Path -LiteralPath $dir) } 10
Remove-ItemProperty -LiteralPath $runOnce -Name $runOnceValue

Step 'Install and uninstall with nothing running'
RunSetup $Installer '/S'
CheckInstalled
RunSetup $uninstaller '/S'
WaitFor "$dir is gone" { -not (Test-Path -LiteralPath $dir) }
WaitFor 'the uninstall entry is gone' { -not (Test-Path -LiteralPath "HKCU:\$uninstallKey") }
WaitFor 'the uninstaller has ended' { @(Get-Process -Name 'Au_', 'Un_*' -ErrorAction SilentlyContinue).Count -eq 0 }
Check (-not (RunOnceCommand)) 'nothing is left for the next sign-in'
foreach ($link in $shortcuts) { Check (-not (Test-Path -LiteralPath $link)) "$link is gone" }
if ($failed.Count) { throw "$($failed.Count) checks failed:`n$($failed -join "`n")" }
Write-Host "`nAll checks passed."
