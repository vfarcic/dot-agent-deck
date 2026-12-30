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

# The uninstaller stops, with nothing removed, when Windows says that another
# program has the app's file open and it cannot close that program. A program that
# looks at new files can have it open for a moment after an install, so an
# uninstall right after one waits until none does, and says which it was. The app
# itself is not waited for: closing it is the uninstaller's work.
function WaitForAppFile {
    if (-not (Test-Path -LiteralPath $app) -or (Get-Process -Name 'dot-agent-deck-desktop*' -ErrorAction SilentlyContinue)) { return }
    $end = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $end) {
        $holders = @([FileHolders]::Of($app))
        if ($holders.Count -eq 0) { return }
        Write-Host "   before the uninstall, the app's file is held by $($holders -join ', ')"
        Start-Sleep -Milliseconds 300
    }
}

# An installer or uninstaller that hangs (a dialog nobody sees) must fail here
# and not at the job's own limit.
function RunSetup([string] $file, [string[]] $arguments, [int] $code = 0) {
    if ((Split-Path -Leaf $file) -eq 'uninstall.exe') { WaitForAppFile }
    $process = Start-Process -FilePath (Resolve-Path -LiteralPath $file) -ArgumentList $arguments -PassThru
    if (-not $process.WaitForExit(180000)) {
        $process.Kill()
        throw "FAILED: $file $arguments did not end within three minutes"
    }
    Check ($process.ExitCode -eq $code) "$(Split-Path -Leaf $file) $arguments exits $code (got $($process.ExitCode))"
    if ((Split-Path -Leaf $file) -eq 'uninstall.exe') {
        # It goes on in a copy of itself.
        UninstallerCopies | ForEach-Object { Write-Host "   it goes on as $($_.ExecutablePath)" }
        WaitFor 'the uninstaller has ended' { @(UninstallerCopies).Count -eq 0 }
        ShowLeft
    }
}

# The questions and messages an uninstaller that is not silent shows, and the
# buttons in them. A test answers them through Windows' own messages, as nobody
# sits at the runner.
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class Dialogs {
    delegate bool Visit(IntPtr window, IntPtr parameter);
    [DllImport("user32.dll")] static extern bool EnumWindows(Visit visit, IntPtr parameter);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, Visit visit, IntPtr parameter);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr window);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr window, StringBuilder name, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeoutW(IntPtr window, uint message, IntPtr w, StringBuilder l, uint flags, uint wait, out IntPtr result);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr window);
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr window, uint message, IntPtr w, IntPtr l);

    static string Text(IntPtr window) {
        var text = new StringBuilder(4096);
        IntPtr result;
        SendMessageTimeoutW(window, 0x000D, (IntPtr) text.Capacity, text, 2, 2000, out result);
        return text.ToString();
    }
    static string Class(IntPtr window) {
        var name = new StringBuilder(256);
        GetClassNameW(window, name, name.Capacity);
        return name.ToString();
    }
    // The dialogs of these processes that take input, each with all its text.
    public static Dictionary<IntPtr, string> Of(uint[] processes) {
        var found = new Dictionary<IntPtr, string>();
        EnumWindows((window, _) => {
            uint process;
            GetWindowThreadProcessId(window, out process);
            if (Array.IndexOf(processes, process) < 0 || !IsWindowVisible(window) || !IsWindowEnabled(window) || Class(window) != "#32770") return true;
            var text = new StringBuilder(Text(window));
            EnumChildWindows(window, (child, __) => { if (IsWindowVisible(child)) text.Append("\n").Append(Text(child)); return true; }, IntPtr.Zero);
            found[window] = text.ToString();
            return true;
        }, IntPtr.Zero);
        return found;
    }
    // Presses, as a click does, the visible button labelled `label`, whatever its access key is.
    public static bool Press(IntPtr window, string label) {
        bool pressed = false;
        EnumChildWindows(window, (child, _) => {
            if (!pressed && IsWindowVisible(child) && IsWindowEnabled(child) && Class(child) == "Button" && Text(child).Replace("&", "") == label)
                pressed = PostMessageW(window, 0x0111, (IntPtr) GetDlgCtrlID(child), child);
            return true;
        }, IntPtr.Zero);
        return pressed;
    }
}
'@

# Runs the uninstaller as a person does. $answers says, in turn, which words a
# dialog has and which button to press in it.
function UninstallByHand([object[]] $answers) {
    WaitForAppFile
    $process = Start-Process -FilePath $uninstaller -PassThru
    foreach ($answer in $answers) {
        $words, $label = $answer
        $end = (Get-Date).AddSeconds(60)
        $said = $null
        while (-not $said -and (Get-Date) -lt $end) {
            Start-Sleep -Milliseconds 300
            $ids = [uint32[]] @(@($process.Id) + @(UninstallerCopies | ForEach-Object ProcessId))
            $dialogs = [Dialogs]::Of($ids)
            foreach ($window in $dialogs.Keys) {
                if ($dialogs[$window].Contains($words) -and [Dialogs]::Press($window, $label)) { $said = $dialogs[$window] }
            }
        }
        if (-not $said) {
            foreach ($text in $dialogs.Values) { Write-Host "   on screen: $text" }
            Check $false "the uninstaller shows '$words' with $label"
            @($process) + @(UninstallerCopies | ForEach-Object { Get-Process -Id $_.ProcessId }) | Where-Object { Alive $_ } | ForEach-Object { $_.Kill() }
            return
        }
        Check $true "$label was pressed in: $($said -replace '\s+', ' ')"
    }
    # Its own window can stay with a Close button, or after an abort with Cancel.
    WaitFor 'the uninstaller has ended' {
        $ids = [uint32[]] @(@($process.Id) + @(UninstallerCopies | ForEach-Object ProcessId))
        $dialogs = [Dialogs]::Of($ids)
        foreach ($window in $dialogs.Keys) {
            if (-not [Dialogs]::Press($window, 'Close') -and $dialogs[$window].Contains('Aborted')) { [void] [Dialogs]::Press($window, 'Cancel') }
        }
        -not (Alive $process) -and @(UninstallerCopies).Count -eq 0
    }
}

# Windows' Restart Manager knows which programs have a file open. It does not
# answer for a folder.
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class FileHolders {
    [StructLayout(LayoutKind.Sequential)]
    struct UniqueProcess { public int Id; public System.Runtime.InteropServices.ComTypes.FILETIME Start; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct ProcessInfo {
        public UniqueProcess Process;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Name;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string Service;
        public int Type; public uint Status; public uint Session;
        [MarshalAs(UnmanagedType.Bool)] public bool Restartable;
    }
    [DllImport("rstrtmgr.dll", CharSet = CharSet.Unicode)]
    static extern int RmStartSession(out uint session, int flags, System.Text.StringBuilder key);
    [DllImport("rstrtmgr.dll", CharSet = CharSet.Unicode)]
    static extern int RmRegisterResources(uint session, uint files, string[] names, uint processes, IntPtr process, uint services, IntPtr service);
    [DllImport("rstrtmgr.dll")]
    static extern int RmGetList(uint session, out uint needed, ref uint count, [In, Out] ProcessInfo[] list, out uint reasons);
    [DllImport("rstrtmgr.dll")]
    static extern int RmEndSession(uint session);

    public static string[] Of(string file) {
        uint session;
        int error = RmStartSession(out session, 0, new System.Text.StringBuilder(33));
        if (error != 0) return new[] { "unknown (error " + error + ")" };
        try {
            error = RmRegisterResources(session, 1, new[] { file }, 0, IntPtr.Zero, 0, IntPtr.Zero);
            uint needed, reasons, count = 32;
            var list = new ProcessInfo[count];
            if (error == 0) error = RmGetList(session, out needed, ref count, list, out reasons);
            if (error != 0) return new[] { "unknown (error " + error + ")" };
            var found = new List<string>();
            for (int i = 0; i < count; i++) found.Add(list[i].Name + " (pid " + list[i].Process.Id + ")");
            return found.ToArray();
        } finally { RmEndSession(session); }
    }
}
'@

# What an uninstall left in the folder, and which programs hold it.
function ShowLeft {
    if (-not (Test-Path -LiteralPath $dir)) { return }
    $left = @(Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue)
    if ($left.Count -eq 0) { Write-Host '   left: the folder, with nothing in it' }
    foreach ($file in $left) {
        $holders = @([FileHolders]::Of($file.FullName))
        Write-Host "   left: $($file.Name), held by $(if ($holders.Count) { $holders -join ', ' } else { 'nothing now' })"
    }
}

function WaitForFolderGone([int] $seconds = 60) {
    WaitFor "$dir is gone" { -not (Test-Path -LiteralPath $dir) } $seconds
    ShowLeft
}

function LogonTasks { , @(Get-ScheduledTask -TaskName 'dot-agent-deck-daemon*' -ErrorAction SilentlyContinue) }

# The files that hold the hooks of each agent the deck installs hooks for.
$hookFiles = @(
    (Join-Path $env:USERPROFILE '.claude\settings.json'),
    (Join-Path $env:USERPROFILE '.codex\hooks.json'),
    (Join-Path $env:USERPROFILE '.gemini\config\hooks.json'),
    (Join-Path $env:USERPROFILE '.config\opencode\plugin\dot-agent-deck.js')
)

function InstallHooks([string] $program) {
    foreach ($agent in 'claude-code', 'codex', 'antigravity', 'opencode') {
        & $program hooks install --agent $agent | Out-Host
        Check ($LASTEXITCODE -eq 0) "hooks install --agent $agent exits 0"
    }
}

# Whether $file names $program, however its backslashes and quotes are written.
function HooksRun([string] $file, [string] $program) {
    if (-not (Test-Path -LiteralPath $file)) { return $false }
    $text = (Get-Content -LiteralPath $file -Raw) -replace '[\\"]+', '\'
    $text.IndexOf($program, [StringComparison]::OrdinalIgnoreCase) -ge 0
}

function Asides { @(Get-ChildItem -LiteralPath $dir -Filter 'dot-agent-deck*.old-*.exe' -ErrorAction SilentlyContinue) }

# What is in the folder, and the file the daemon runs from under its name now.
function Show($daemon) {
    Get-ChildItem -LiteralPath $dir -ErrorAction SilentlyContinue |
        ForEach-Object { Write-Host "   $($_.CreationTime.ToString('HH:mm:ss.fff')) $($_.Length) $($_.Name)" }
    Get-CimInstance Win32_Process -Filter "ProcessId = $($daemon.Id)" |
        ForEach-Object { Write-Host "   the daemon runs from $($_.ExecutablePath)" }
}

# Microsoft's console files while they are set aside, which a daemon that has run
# a pane, and each pane it runs, hold open.
function ConsoleAsides { , @(Asides | Where-Object Name -CMatch '^dot-agent-deck-con(pty|sole)\.old-[0-9a-f]{16}\.exe$') }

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
    # Microsoft's console, which the deck runs its panes in, and nothing else.
    $libraries = @(Get-ChildItem -LiteralPath $dir -Filter '*.dll' | ForEach-Object Name)
    Check ("$libraries" -ceq 'conpty.dll') "the only DLL beside the programs is conpty.dll (found: $libraries)"
    foreach ($file in 'conpty.dll', 'OpenConsole.exe') {
        $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $dir $file)
        Check ($signature.Status -eq 'Valid' -and $signature.SignerCertificate.Subject -match 'CN=Microsoft Corporation') "$file has Microsoft's signature ($($signature.Status))"
    }
    Check (Test-Path -LiteralPath (Join-Path $dir 'conpty-LICENSE.txt')) 'their licence is there'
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
        ShowLeft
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
