# Updates the installed DOT Deck through its own window on a Windows runner, and
# checks what that leaves and what it leaves alone (PRD #2829). `ci.yml`'s
# `build-windows-desktop` runs it after `windows-desktop-smoke.ps1`, which leaves
# the account without DOT Deck.
#
#   pwsh .github/scripts/windows-desktop-update.ps1 -From <exe> -FromVersion <v> -To <exe> -ToVersion <v>
#
# -From is built with the test-only inputs, so that the app takes releases from
# windows-release-fixture.ps1. -To is what a release would carry.
param(
    [Parameter(Mandatory)] [string] $From,
    [Parameter(Mandatory)] [string] $FromVersion,
    [Parameter(Mandatory)] [string] $To,
    [Parameter(Mandatory)] [string] $ToVersion
)
. (Join-Path $PSScriptRoot 'windows-desktop-common.ps1')

$fixturePort = 8129
$fixtureLog = Join-Path $env:RUNNER_TEMP 'release-fixture.log'
$fixtureErrors = Join-Path $env:RUNNER_TEMP 'release-fixture-errors.log'
$pane = 'ping.exe -t 127.0.0.77'
$tools = Join-Path $env:USERPROFILE 'deck-tools'
$settings = Join-Path $env:APPDATA 'dot-agent-deck\desktop.toml'

# Starts the release server and waits until it answers.
function StartFixture([string[]] $extra = @()) {
    $arguments = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$(Join-Path $PSScriptRoot 'windows-release-fixture.ps1')`"",
        '-Installer', "`"$(Resolve-Path -LiteralPath $To)`"", '-Version', $ToVersion, '-Port', $fixturePort) + $extra
    # The PowerShell every Windows has, which is what a person tries it with. It
    # must not look for its modules where this newer one keeps its own.
    $process = Start-Process -FilePath (Join-Path $system32 'WindowsPowerShell\v1.0\powershell.exe') `
        -ArgumentList $arguments -PassThru -WindowStyle Hidden -Environment @{ PSModulePath = $null } `
        -RedirectStandardOutput $fixtureLog -RedirectStandardError $fixtureErrors
    WaitFor 'the release server answers' {
        try { (Invoke-RestMethod "http://localhost:$fixturePort/api/latest").tag_name -ceq "v$ToVersion" } catch { $false }
    }
    Get-Content $fixtureErrors | Out-Host
    $process
}

function StopFixture($process) {
    $process.Kill()
    $process.WaitForExit()
}

function Hashes {
    $files = $app, $cli, (Join-Path $dir 'conpty.dll'), (Join-Path $dir 'OpenConsole.exe')
    ($files | ForEach-Object { (Get-FileHash -LiteralPath $_).Hash }) -join ' '
}

function PaneProcess { @(Get-CimInstance Win32_Process -Filter "Name = 'PING.EXE'" | Where-Object CommandLine -Match '127\.0\.0\.77') }

# What must hold whatever became of an update.
function CheckUndisturbed {
    Check (Alive $running) "the app (pid $($running.Id)) is still open"
    Check (Alive $daemon) "the daemon (pid $($daemon.Id)) is still running"
    $now = @(PaneProcess)
    Check ($now.Count -eq 1 -and $now[0].ProcessId -eq $paneId) "the pane still runs the same process (pid $paneId)"
}

function CheckUnchanged {
    CheckUndisturbed
    Check ((Hashes) -ceq $before) 'the programs and the console files are the ones from before'
    $listed = (Get-ItemProperty -LiteralPath "HKCU:\$uninstallKey").DisplayVersion
    Check ($listed -ceq $FromVersion) "Windows lists version $listed"
    Check (@(Asides).Count -eq 0) 'nothing was left set aside'
    $left = @(Get-ChildItem (Join-Path $env:LOCALAPPDATA 'dot-agent-deck\upgrade') -ErrorAction SilentlyContinue)
    Check ($left.Count -eq 0) "the download is gone: $left"
}

Step "Install $FromVersion, with another CLI beside it on PATH"
Check (-not (Test-Path -LiteralPath $dir)) "$dir is not there yet"
RunSetup $From '/S'
$Version = $FromVersion
CheckInstalled
New-Item -ItemType Directory -Force $tools | Out-Null
Copy-Item -LiteralPath $cli -Destination $tools

Step 'Start the app, a daemon and a pane'
OpenDebugging
$server = StartFixture '-WrongChecksum'
$testInputs = @{
    DOT_AGENT_DECK_TEST_WINDOWS_BUILDS_PUBLISHED = '1'
    DOT_AGENT_DECK_TEST_RELEASES_API_URL         = "http://localhost:$fixturePort/api/latest"
    DOT_AGENT_DECK_TEST_RELEASES_LIST_API_URL    = "http://localhost:$fixturePort/api/list"
    DOT_AGENT_DECK_TEST_RELEASE_DOWNLOAD_BASE    = "http://localhost:$fixturePort/download"
}
$running, $daemon = StartDaemonFromApp $testInputs "$dir;$tools;$system32"
Drive 'start-pane' $pane
WaitFor 'the pane runs its program' { @(PaneProcess).Count -eq 1 }
$paneId = @(PaneProcess)[0].ProcessId
# The pane runs in the console the installer brought, not in Windows' own.
$daemon.Refresh()
$loaded = @($daemon.Modules | Where-Object ModuleName -EQ 'conpty.dll' | ForEach-Object FileName)
Check ("$loaded" -eq (Join-Path $dir 'conpty.dll')) "the daemon uses the conpty.dll of this folder (found: $loaded)"
$consoles = @(Get-CimInstance Win32_Process -Filter "Name = 'OpenConsole.exe'" | ForEach-Object ExecutablePath)
Check ($consoles -contains (Join-Path $dir 'OpenConsole.exe')) "the pane's console is the OpenConsole.exe of this folder (found: $consoles)"
Drive 'zoom' '1.25'
$settingsBefore = (Get-FileHash -LiteralPath $settings).Hash
Drive 'offers' $tools
$before = Hashes

Step 'An installer with a wrong checksum changes nothing'
Drive 'update' 'does not match checksums-desktop.txt'
CheckUnchanged
StopFixture $server

Step 'No release server changes nothing'
Drive 'update' 'Cannot download'
CheckUnchanged

Step 'A program that cannot be replaced changes nothing'
$server = StartFixture
# Open without allowing others to rename it, as some backup programs do.
$held = [IO.File]::Open($app, 'Open', 'Read', 'Read')
Drive 'update' 'could not replace a file'
$held.Dispose()
CheckUnchanged

Step 'A console file that cannot be replaced changes nothing'
# The last file the installer sets aside, so that the other three are put back.
$held = [IO.File]::Open((Join-Path $dir 'OpenConsole.exe'), 'Open', 'Read', 'Read')
Drive 'update' 'could not replace a file'
$held.Dispose()
CheckUnchanged

Step "Update to $ToVersion"
InstallHooks $cli
$started = Get-Date
Drive 'update' ''
Write-Host "   it took $([int] ((Get-Date) - $started).TotalSeconds) s"
CheckUndisturbed
$Version = $ToVersion
CheckInstalled
Check ((ConsoleAsides).Count -eq 2) "the console files the pane runs in were set aside: $((ConsoleAsides) | ForEach-Object Name)"
Check ((Get-FileHash $app).Hash -cne $before.Split(' ')[0]) 'the app is another program than before'
foreach ($file in $hookFiles) { Check (HooksRun $file $cli) "$file still runs $cli" }
Check ((& (Join-Path $tools 'dot-agent-deck.exe') --version) -ceq "dot-agent-deck $FromVersion") 'the separate CLI was left alone'

Step 'Relaunch'
$served = @(Get-Content $fixtureLog).Count
Drive 'relaunch'
WaitFor 'the old app has ended' { -not (Alive $running) }
WaitFor 'the new app is open' { @(Get-Process -Name 'dot-agent-deck-desktop' -ErrorAction SilentlyContinue).Count -eq 1 }
$running = Get-Process -Name 'dot-agent-deck-desktop'
Check ($running.Path -eq $app) "it runs from $($running.Path)"
Drive 'expect-zoom' '1.25'
Check ((Get-FileHash -LiteralPath $settings).Hash -ceq $settingsBefore) 'the settings file is the one from before'
Drive 'keep-daemon'
CheckUndisturbed
WaitFor 'the replaced app is gone' { @(Get-ChildItem -LiteralPath $dir -Filter 'dot-agent-deck-desktop.old-*.exe').Count -eq 0 }

# The new app is what a release carries. It was given the same test-only inputs,
# and nothing in it reads them.
Drive 'offers-nothing'
$after = @(Get-Content $fixtureLog).Count
Check ($after -eq $served) "a shipped build never asked the test's release server ($served lines before, $after now)"
StopFixture $server

Step 'Install over the open app, then uninstall with it open'
RunSetup $To '/S'
CheckUndisturbed
CheckInstalled
RunSetup $uninstaller '/S'
WaitFor 'the app was closed' { -not (Alive $running) }
Check (Alive $daemon) "the daemon (pid $($daemon.Id)) is still running"
Check (@(Get-ChildItem -LiteralPath $dir -Filter 'dot-agent-deck-desktop*').Count -eq 0) 'nothing of the app is left'
foreach ($file in 'conpty.dll', 'OpenConsole.exe', 'conpty-LICENSE.txt') {
    Check (-not (Test-Path -LiteralPath (Join-Path $dir $file))) "$file is gone"
}
Check ((ConsoleAsides).Count -ge 2) 'the console files the pane runs in are still there, set aside'
Stop-Process -Id $paneId -Force
WaitFor 'the pane has ended' { @(PaneProcess).Count -eq 0 }
& $cli daemon stop | Out-Host
WaitFor 'the daemon has ended' { -not (Alive $daemon) }
CleanUpAtSignIn
WaitFor "$dir is gone" { -not (Test-Path -LiteralPath $dir) }
Remove-Item -LiteralPath $tools -Recurse -Force
Finish
