# Offers one DOT Deck installer as a release, from this computer, to an app built
# with the test-only inputs (PRD #2829). `windows-desktop-update.ps1` uses it in CI,
# and docs/develop/desktop-gui-packaging.md ("Trying an update by hand") on a
# Windows desktop. It runs in the Windows PowerShell every Windows has, and needs no
# administrator.
#
#   powershell -ExecutionPolicy Bypass -File windows-release-fixture.ps1 -Installer <exe> -Version <v>
#
# -WrongChecksum lists another hash than the installer's. Ctrl+C ends it.
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $Version,
    [int] $Port = 8129,
    [switch] $WrongChecksum
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$asset = 'dot-agent-deck-desktop-windows-amd64.exe'
$bytes = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Installer).ProviderPath)
$hash = (Get-FileHash -LiteralPath $Installer -Algorithm SHA256).Hash.ToLowerInvariant()
if ($WrongChecksum) { $hash = '0' * 64 }
$prerelease = if ($Version.Contains('-')) { 'true' } else { 'false' }
$release = "{`"tag_name`":`"v$Version`",`"draft`":false,`"prerelease`":$prerelease}"
function Text([string] $value) { , [Text.Encoding]::UTF8.GetBytes($value) }
$answers = @{
    '/api/latest'                                 = Text $release
    '/api/list'                                   = Text "[$release]"
    "/download/v$Version/checksums-desktop.txt"   = Text "$hash  $asset`n"
    "/download/v$Version/$asset"                  = $bytes
}

# `localhost`, because Windows lets only an administrator listen on another name.
$base = "http://localhost:$Port"
$listener = [Net.HttpListener]::new()
$listener.Prefixes.Add("$base/")
$listener.Start()
Write-Host "Offering v$Version from $base. In another PowerShell window, close DOT Deck and start it with:"
Write-Host ''
Write-Host "  `$env:DOT_AGENT_DECK_TEST_WINDOWS_BUILDS_PUBLISHED = '1'"
Write-Host "  `$env:DOT_AGENT_DECK_TEST_RELEASES_API_URL = '$base/api/latest'"
Write-Host "  `$env:DOT_AGENT_DECK_TEST_RELEASES_LIST_API_URL = '$base/api/list'"
Write-Host "  `$env:DOT_AGENT_DECK_TEST_RELEASE_DOWNLOAD_BASE = '$base/download'"
Write-Host "  & `"`$env:LOCALAPPDATA\DOT Deck\dot-agent-deck-desktop.exe`""
Write-Host ''
try {
    while ($true) {
        # Asked in slices, so that Ctrl+C is answered.
        $pending = $listener.GetContextAsync()
        while (-not $pending.Wait(300)) { }
        $context = $pending.Result
        $path = $context.Request.Url.AbsolutePath
        $body = $answers[$path]
        $context.Response.StatusCode = if ($null -ne $body) { 200 } else { 404 }
        Write-Host "$($context.Response.StatusCode) $path"
        try {
            if ($null -ne $body) {
                $context.Response.ContentLength64 = $body.Length
                $context.Response.OutputStream.Write($body, 0, $body.Length)
            }
            $context.Response.Close()
        } catch {
            Write-Host "   the app stopped reading: $($_.Exception.Message)"
        }
    }
} finally {
    $listener.Stop()
}
