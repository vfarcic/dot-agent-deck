# What windows-desktop-smoke.ps1 and windows-desktop-update.ps1 share (PRD #2829).
# Both install into the account they run in, so this refuses to run outside GitHub
# Actions, where that account is somebody's own.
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

# NSIS runs an uninstaller from a folder of its own, %TEMP%\~nsu<n>.tmp.
function UninstallerCopies { Get-CimInstance Win32_Process | Where-Object ExecutablePath -Match '\\~nsu[^\\]*\.tmp\\' }

# An installer or uninstaller that hangs (a dialog nobody sees) must fail here
# and not at the job's own limit.
function RunSetup([string] $file, [string[]] $arguments) {
    $process = Start-Process -FilePath (Resolve-Path -LiteralPath $file) -ArgumentList $arguments -PassThru
    if (-not $process.WaitForExit(180000)) {
        $process.Kill()
        throw "FAILED: $file $arguments did not end within three minutes"
    }
    Check ($process.ExitCode -eq 0) "$(Split-Path -Leaf $file) $arguments exits 0 (got $($process.ExitCode))"
    if ($file -eq $uninstaller) {
        # It goes on in a copy of itself.
        UninstallerCopies | ForEach-Object { Write-Host "   it goes on as $($_.ExecutablePath)" }
        WaitFor 'the uninstaller has ended' { @(UninstallerCopies).Count -eq 0 }
    }
}

function LogonTasks { , @(Get-ScheduledTask -TaskName 'dot-agent-deck-daemon*' -ErrorAction SilentlyContinue) }

function Asides { @(Get-ChildItem -LiteralPath $dir -Filter 'dot-agent-deck*.old-*.exe' -ErrorAction SilentlyContinue) }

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
#
# $extra is what else goes into its environment.
function StartDaemonFromApp([hashtable] $extra = @{}, [string] $path = $system32) {
    $links = Join-Path $env:LOCALAPPDATA 'dot-agent-deck\telemetry\bin'
    Remove-Item -LiteralPath $links -Recurse -Force -ErrorAction SilentlyContinue
    $set = @{
        PATH                              = $path
        # The runner's checkout has no part in finding the CLI.
        DOT_AGENT_DECK_BINARY             = $null
        DAD_VERSION                       = $null
        # A daemon without agents ends itself after a while otherwise.
        DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS = '0'
    }
    foreach ($name in $extra.Keys) { $set[$name] = $extra[$name] }
    $process = Start-Process -FilePath $app -WorkingDirectory $env:USERPROFILE -Environment $set -PassThru
    & node (Join-Path $PSScriptRoot 'windows-desktop-drive.mjs') $port start-daemon | Out-Host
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

# Lets the app's window be used by windows-desktop-drive.mjs.
function OpenDebugging {
    New-Item -Path $webviewArguments -Force | Out-Null
    Set-ItemProperty -LiteralPath $webviewArguments -Name (Split-Path -Leaf $app) -Value "--remote-debugging-port=$port"
}

# Does one thing in the app's window. What it could not do is a failed check.
function Drive([string] $command, [string] $argument = '') {
    & node (Join-Path $PSScriptRoot 'windows-desktop-drive.mjs') $port $command $argument | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "FAILED: $command $argument" }
}

# Runs what an uninstall left for the next sign-in.
function CleanUpAtSignIn {
    $command = RunOnceCommand
    # Without a command this would wait for a shell that nobody closes.
    if (-not $command) {
        Get-ChildItem -LiteralPath $dir -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "   left: $($_.Name)" }
        throw 'FAILED: the uninstaller left nothing for the next sign-in'
    }
    $arguments = $command -replace '^cmd\.exe ', ''
    Start-Process -FilePath (Join-Path $system32 'cmd.exe') -ArgumentList $arguments -WindowStyle Hidden -Wait
    Remove-ItemProperty -LiteralPath $runOnce -Name $runOnceValue
}

function Finish {
    if ($failed.Count) { throw "$($failed.Count) checks failed:`n$($failed -join "`n")" }
    Write-Host "`nAll checks passed."
}
