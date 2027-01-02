# Installs, uses, reinstalls and uninstalls the DOT Deck installer on a Windows
# runner, and checks what each step leaves (PRD #2829). `ci.yml`'s
# `build-windows-desktop` runs it;
# docs/develop/desktop-gui-packaging.md ("The Windows installer") says what the
# installer promises.
#
#   pwsh .github/scripts/windows-desktop-smoke.ps1 -Installer <exe> -Version <v>
#
# It refuses to run outside GitHub Actions (windows-desktop-common.ps1).
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $Version
)
. (Join-Path $PSScriptRoot 'windows-desktop-common.ps1')

Step 'Install'
Check (-not (Test-Path -LiteralPath $dir)) "$dir is not there yet"
RunSetup $Installer '/S'
CheckInstalled

Step 'Start the daemon from the installed app'
OpenDebugging
$running, $daemon = StartDaemonFromApp

Step 'Start the app while it is open'
$second = Start-Process -FilePath $app -WorkingDirectory $env:USERPROFILE -PassThru
if (-not $second.WaitForExit(30000)) {
    $second.Kill()
    Check $false 'the second start ends by itself'
} else {
    Check ($second.ExitCode -eq 0) "the second start ended with $($second.ExitCode)"
}
Check (Alive $running) 'the app that was open still is'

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
& $cli daemon install | Out-Host
Check ((LogonTasks).Count -eq 1) 'a logon task runs this copy'
RunSetup $uninstaller '/S'
WaitFor 'the app is gone' { -not (Test-Path -LiteralPath $app) }
WaitFor 'the uninstaller is gone' { -not (Test-Path -LiteralPath $uninstaller) }
WaitFor 'the clean-up at the next sign-in is registered' { RunOnceCommand }
Check (Alive $daemon) "the daemon (pid $($daemon.Id)) is still running"
Check (Test-Path -LiteralPath $cli) 'and still has its program, which its agents run too'
Check (-not (Test-Path -LiteralPath "HKCU:\$uninstallKey")) 'the uninstall entry is gone'
Check ((LogonTasks).Count -eq 0) 'the logon task is gone'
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
WaitForFolderGone 10
Remove-ItemProperty -LiteralPath $runOnce -Name $runOnceValue

Step 'Install and uninstall with nothing running'
RunSetup $Installer '/S'
CheckInstalled
RunSetup $uninstaller '/S'
WaitForFolderGone
WaitFor 'the uninstall entry is gone' { -not (Test-Path -LiteralPath "HKCU:\$uninstallKey") }
Check (-not (RunOnceCommand)) 'nothing is left for the next sign-in'
foreach ($link in $shortcuts) { Check (-not (Test-Path -LiteralPath $link)) "$link is gone" }

Step 'Uninstall while another program holds a file for a moment'
RunSetup $Installer '/S'
# Not the app's file: Tauri's uninstaller closes whatever has that one open, which
# would be this script.
$held = [IO.File]::Open($uninstaller, 'Open', 'Read', 'Read')
# The uninstaller's first try at this file comes right after it deleted the CLI.
$release = Start-ThreadJob {
    $end = (Get-Date).AddSeconds(60)
    while ((Test-Path -LiteralPath $using:cli) -and (Get-Date) -lt $end) { Start-Sleep -Milliseconds 50 }
    Start-Sleep -Seconds 1
    (Test-Path -LiteralPath $using:uninstaller) -and -not (Test-Path -LiteralPath $using:cli)
    ($using:held).Dispose()
}
RunSetup $uninstaller '/S'
Check (Receive-Job $release -Wait -AutoRemoveJob) 'uninstall.exe could not be deleted at the first try'
WaitForFolderGone
Check (-not (RunOnceCommand)) 'nothing is left for the next sign-in'

Step 'Uninstall while another program keeps a file open'
RunSetup $Installer '/S'
$held = [IO.File]::Open($uninstaller, 'Open', 'Read', 'Read')
RunSetup $uninstaller '/S'
Check (Test-Path -LiteralPath $uninstaller) "$uninstaller is still there"
foreach ($file in $app, $cli) { Check (-not (Test-Path -LiteralPath $file)) "$file is gone" }
Check (-not (Test-Path -LiteralPath "HKCU:\$uninstallKey")) 'the uninstall entry is gone'
Check ([bool] (RunOnceCommand)) 'the clean-up at the next sign-in is registered'
$held.Dispose()
CleanUpAtSignIn
WaitForFolderGone 10

Step 'Uninstall while another program works in the folder'
RunSetup $Installer '/S'
$shell = Start-Process -FilePath (Join-Path $system32 'ping.exe') -ArgumentList '-n', '120', '127.0.0.1' -WorkingDirectory $dir -WindowStyle Hidden -PassThru
RunSetup $uninstaller '/S'
Check (@(Get-ChildItem -LiteralPath $dir -Force).Count -eq 0) 'only the empty folder is left'
Check ([bool] (RunOnceCommand)) 'the clean-up at the next sign-in is registered'
$shell.Kill()
$shell.WaitForExit()
CleanUpAtSignIn
WaitForFolderGone 10

Step 'Uninstall while the daemon that the logon task started runs'
RunSetup $Installer '/S'
& $cli daemon install | Out-Host
Check ($LASTEXITCODE -eq 0) 'daemon install started the daemon'
$processes = @(Get-Process -Name 'dot-agent-deck')
Check ($processes.Count -eq 2) "the task runs a supervisor and a daemon (found $($processes.Count))"
RunSetup $uninstaller '/S'
WaitFor 'the logon task is gone' { (LogonTasks).Count -eq 0 }
Check (@($processes | Where-Object { Alive $_ }).Count -eq 2) 'both are still running'
& $cli daemon stop | Out-Host
WaitFor 'both have ended' { @($processes | Where-Object { Alive $_ }).Count -eq 0 }
CleanUpAtSignIn
WaitForFolderGone

# $env:DECK_SMOKE is a variable cmd.exe finds, and it names a folder beside the
# one whose name is %DECK_SMOKE%.
$env:DECK_SMOKE = 'deck-smoke-other'
$named = Join-Path $env:LOCALAPPDATA '%DECK_SMOKE%'
# The command that an uninstall leaves names the folder's path and its last part,
# and the longest one has 156 other characters. Windows runs 260.
$most = 260 - 156 - $name.Length
$longest = Join-Path $env:LOCALAPPDATA "$('x' * ($most - $env:LOCALAPPDATA.Length - $name.Length - 2))\$name"

Step 'Refuse a folder that the clean-up at the next sign-in could not name'
foreach ($folder in "$named\$name", $longest.Replace('x\', 'xx\'), "$env:LOCALAPPDATA\$('x' * 150)\$name") {
    # NSIS reads /D= to the end of the line, without quotes.
    RunSetup $Installer '/S', "/D=$folder" 4
    Check (-not (Test-Path -LiteralPath $folder)) "$folder is not there"
    Check (-not (Test-Path -LiteralPath "HKCU:\$uninstallKey")) 'nothing is registered'
    if (Test-Path -LiteralPath "$folder\uninstall.exe") { RunSetup "$folder\uninstall.exe" '/S' }
    Remove-Item -LiteralPath (Split-Path -Parent $folder) -Recurse -Force
}

Step 'Uninstall from the longest folder it installs into'
$usual = $dir, $app, $cli, $uninstaller
$dir = $longest
$app, $cli, $uninstaller = 'dot-agent-deck-desktop.exe', 'dot-agent-deck.exe', 'uninstall.exe' | ForEach-Object { Join-Path $dir $_ }
RunSetup $Installer '/S', "/D=$dir"
CheckInstalled
$held = [IO.File]::Open($uninstaller, 'Open', 'Read', 'Read')
RunSetup $uninstaller '/S'
$held.Dispose()
Write-Host "   $(RunOnceCommand)"
CleanUpAtSignIn
WaitForFolderGone 10
Remove-Item -LiteralPath (Split-Path -Parent $dir)
$dir, $app, $cli, $uninstaller = $usual

Step 'Uninstall from a folder that was renamed to what cmd.exe reads as a variable'
RunSetup $Installer '/S'
$other = Join-Path $env:LOCALAPPDATA $env:DECK_SMOKE
New-Item -ItemType Directory $other | Out-Null
foreach ($file in $cli, $uninstaller) { Copy-Item -LiteralPath $file -Destination $other }
Rename-Item -LiteralPath $dir -NewName (Split-Path -Leaf $named)
$held = [IO.File]::Open("$named\uninstall.exe", 'Open', 'Read', 'Read')
RunSetup "$named\uninstall.exe" '/S'
$held.Dispose()
Check (-not (RunOnceCommand)) 'nothing is left for the next sign-in'
if (RunOnceCommand) { CleanUpAtSignIn }
Check (@(Get-ChildItem -LiteralPath $other).Count -eq 2) 'the other folder has both its files'
Remove-Item -LiteralPath $named, $other -Recurse -Force
# They open the folder's former name, so the uninstaller left them.
$shortcuts | Where-Object { Test-Path -LiteralPath $_ } | Remove-Item

Step 'Uninstall with hooks that run this copy'
RunSetup $Installer '/S'
InstallHooks $cli
foreach ($file in $hookFiles) { Check (HooksRun $file $cli) "$file runs $cli" }
RunSetup $uninstaller '/S'
WaitForFolderGone
foreach ($file in $hookFiles) { Check (-not (HooksRun $file $cli)) "$file does not run it any more" }

Step 'Terminals in the app show what their shells wrote'
RunSetup $Installer '/S'
$running, $daemon = StartDaemonFromApp
Drive 'console-pane' 'cmd'
Drive 'console-pane' 'powershell'
& $cli daemon stop | Out-Host
WaitFor 'the daemon is gone' { -not (Alive $daemon) }

Step 'Cancel the uninstaller at its last question'
InstallHooks $cli
# The daemon is stopped, so the open app is all it asks about.
UninstallByHand @('Uninstall', 'Uninstall'), @('is running', 'Cancel')
Check (Alive $running) 'the app is still open'
CheckInstalled
foreach ($file in $hookFiles) { Check (HooksRun $file $cli) "$file still runs $cli" }
CloseApp $running

Step 'Uninstall with a linked settings file'
$linked = $hookFiles[1]
$target = Join-Path $env:USERPROFILE 'linked-hooks.json'
Move-Item -LiteralPath $linked -Destination $target
New-Item -ItemType SymbolicLink -Path $linked -Target $target | Out-Null
RunSetup $uninstaller '/S'
WaitForFolderGone
Check (HooksRun $target $cli) 'the linked file is as it was'
RunSetup $Installer '/S'
UninstallByHand @('Uninstall', 'Uninstall'), @('could not be removed', 'OK')
WaitForFolderGone
Remove-Item -LiteralPath $linked, $target

Step 'Uninstall with a logon task and hooks that run another copy'
RunSetup $Installer '/S'
$other = Join-Path $env:USERPROFILE 'deck-other'
New-Item -ItemType Directory -Force $other | Out-Null
Copy-Item -LiteralPath $cli -Destination $other
$otherCli = Join-Path $other 'dot-agent-deck.exe'
& $otherCli daemon install | Out-Host
Check ((LogonTasks).Count -eq 1) 'a logon task runs the other copy'
InstallHooks $otherCli
RunSetup $uninstaller '/S'
WaitForFolderGone
Check ((LogonTasks).Count -eq 1) 'the logon task is still there'
foreach ($file in $hookFiles) { Check (HooksRun $file $otherCli) "$file still runs the other copy" }
& $otherCli hooks uninstall --only-this-program | Out-Host
Check ($LASTEXITCODE -eq 0) 'the other copy removes its own hooks'
foreach ($file in $hookFiles) { Check (-not (HooksRun $file $otherCli)) "$file does not run it any more" }
& $otherCli daemon uninstall | Out-Host
Check ((LogonTasks).Count -eq 0) 'the other copy removes it'
& $otherCli daemon stop | Out-Host
WaitFor 'its daemon has ended' { @(Get-Process -Name 'dot-agent-deck' -ErrorAction SilentlyContinue).Count -eq 0 }
WaitFor 'the other copy can be deleted' { Remove-Item -LiteralPath $other -Recurse -Force -ErrorAction SilentlyContinue; -not (Test-Path -LiteralPath $other) }
Finish
