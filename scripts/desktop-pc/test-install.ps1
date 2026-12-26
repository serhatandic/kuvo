# Tests a release's install.ps1 as a person runs it, `irm <address> | iex`, with a web server of this
# test's own in place of the release's. Nothing is installed or opened: Start-Process is this test's, and
# notes what it was given. In Windows PowerShell 5.1 and PowerShell 7, on any system (what the script asks
# Windows about the PC is answered by this test too).
#
#   test-install.ps1 <install.ps1>
#
# Everything it writes is in a temporary folder of its own, gone at the end.
param([Parameter(Mandatory)][string]$Script)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$text = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $Script).ProviderPath)
$base = Join-Path ([IO.Path]::GetTempPath()) "kuvo-test-$([Guid]::NewGuid().ToString('N'))"
$null = New-Item -ItemType Directory $base
$before = @{ OS = $env:OS; TEMP = $env:TEMP; TMP = $env:TMP; TMPDIR = $env:TMPDIR }
$env:OS = 'Windows_NT'
foreach ($name in 'TEMP', 'TMP', 'TMPDIR') { Set-Item "env:$name" $base }

function Same($Got, $Wanted, [string]$What) { if ("$Got" -cne "$Wanted") { throw "$What`n  got:    $Got`n  wanted: $Wanted" } }
function Sum([byte[]]$Bytes) { $sha = [Security.Cryptography.SHA256]::Create(); [BitConverter]::ToString($sha.ComputeHash($Bytes)).Replace('-', '').ToLowerInvariant() }

# The release: two setups that differ, and what the server does with each folder's.
$files = @{}
foreach ($kind in 'x64', 'arm64') { $bytes = New-Object byte[] 3000000; (New-Object Random ($kind.Length)).NextBytes($bytes); $files["KuvoSetup-$kind.exe"] = $bytes }
$site = [hashtable]::Synchronized(@{ files = $files; scripts = @{}; asked = [Collections.ArrayList]::Synchronized((New-Object Collections.ArrayList)) })
for ($port = 18795; ; $port++) {
    $listener = New-Object Net.HttpListener
    $listener.Prefixes.Add("http://localhost:$port/")
    try { $listener.Start(); break } catch { if ($port -gt 18850) { throw } }
}
$server = [PowerShell]::Create()
$null = $server.AddScript({
    param($listener, $site)
    while ($listener.IsListening) {
        try { $context = $listener.GetContext() } catch { break }
        $null, $folder, $name = $context.Request.Url.AbsolutePath.Split('/')
        $answer = $context.Response
        try {
            if ($name -eq 'install.ps1') { $data = [Text.Encoding]::ASCII.GetBytes($site.scripts[$folder]) }
            else { $null = $site.asked.Add($name); $data = [byte[]]$site.files[$name].Clone() }
            # (As GitHub hands out a release's files.)
            $answer.ContentType = 'application/octet-stream'
            if ($folder -eq 'gone' -and $name -ne 'install.ps1') { $answer.StatusCode = 404; $answer.Close(); continue }
            if ($folder -eq 'proxy' -and $name -ne 'install.ps1') { $answer.StatusCode = 407; $answer.Close(); continue }
            if ($folder -eq 'byte' -and $name -ne 'install.ps1') { $data[1500000] = $data[1500000] -bxor 1 }
            if ($folder -eq 'more' -and $name -ne 'install.ps1') { $data += [byte[]](1, 2, 3) }
            $answer.ContentLength64 = $data.Length
            if ($folder -eq 'cut' -and $name -ne 'install.ps1') { $answer.OutputStream.Write($data, 0, 1500000); $answer.OutputStream.Flush(); $answer.Abort(); continue }
            $answer.OutputStream.Write($data, 0, $data.Length)
            $answer.Close()
        } catch { try { $answer.Abort() } catch { } }
    }
}).AddArgument($listener).AddArgument($site)
$serving = $server.BeginInvoke()

# The script as it's published, but for where its files are and which they are.
function Written([string]$From) {
    $new = [regex]::Replace($text, "(?m)^    \`$from = '[^']*'", "    `$from = '$From'")
    foreach ($kind in 'x64', 'arm64') {
        $bytes = $files["KuvoSetup-$kind.exe"]
        $new = [regex]::Replace($new, "\b$kind = @\{ sum = '[^']*'; bytes = \[long\]'[^']*' \}", "$kind = @{ sum = '$(Sum $bytes)'; bytes = [long]'$($bytes.Length)' }")
    }
    $new
}
foreach ($folder in 'good', 'byte', 'more', 'cut', 'gone', 'proxy') { $site.scripts[$folder] = Written "http://localhost:$port/$folder" }
$site.scripts['offline'] = Written 'http://localhost:9'

# The PC, as Windows would say it is; and what's opened, and said.
$pc = @{}
function Get-ItemProperty([string]$Path) {
    if ($Path -like '*CurrentVersion') { @{ CurrentBuildNumber = $pc.build } }
    elseif ($Path -like '*Session Manager\Environment') { @{ PROCESSOR_ARCHITECTURE = $pc.processor } }
    else { throw "The script asked for $Path" }
}
function Start-Process([string]$FilePath, [string]$WorkingDirectory, [switch]$PassThru) {
    if ($WorkingDirectory -cne "$env:USERPROFILE") { throw "It opens in $WorkingDirectory" }
    if ($pc.refuses) { throw 'An Application Control policy has blocked this file.' }
    $pc.opened += @("$(Split-Path -Leaf $FilePath) $(Sum ([IO.File]::ReadAllBytes($FilePath)))")
    $ended = New-Object PSObject
    $ended | Add-Member ScriptMethod WaitForExit { param($milliseconds) if ($pc.stops) { throw (New-Object Management.Automation.PipelineStoppedException) }; $true }
    $ended
}
function Write-Host([Parameter(Position = 0)]$Object, $ForegroundColor) { $pc.said += @("$Object") }
function Run([string]$Folder, [int]$Ends, [string]$Says, [string]$Opens, [hashtable]$Of = @{}) {
    $pc.Clear(); $pc.build = '26200'; $pc.processor = 'AMD64'; $pc.opened = @(); $pc.said = @()
    foreach ($key in $Of.Keys) { $pc[$key] = $Of[$key] }
    $site.asked.Clear()
    $global:LASTEXITCODE = 7
    Invoke-RestMethod "http://localhost:$port/$Folder/install.ps1" | Invoke-Expression
    $said = $pc.said -join "`n"
    Same $LASTEXITCODE $Ends "$Folder ended wrongly, having said: $said"
    if (-not $said.Contains($Says)) { throw "$Folder didn't say: $Says`n  it said: $said" }
    Same ($pc.opened -join ' ') $Opens "$Folder opened something else"
    Same (@(Get-ChildItem $base).Name -join ' ') '' "$Folder left something behind"
    Same $ErrorActionPreference 'Stop' 'The script changed a setting of the window it ran in'
    foreach ($name in 'version', 'setups', 'work', 'told') { if (Test-Path "variable:$name") { throw "The script left `$$name in the window it ran in" } }
}
try {
    $broken = $null
    $null = [Management.Automation.Language.Parser]::ParseInput($text, [ref]$null, [ref]$broken)
    if ($broken) { throw "PowerShell $($PSVersionTable.PSVersion) doesn't read it: $($broken[0].Message)" }
    if ($text -cmatch '[^\x00-\x7f]') { throw 'It isn''t all ASCII' }
    'ok   PowerShell reads it, and it''s all ASCII'

    $x64 = "KuvoSetup-x64.exe $(Sum $files['KuvoSetup-x64.exe'])"; $arm64 = "KuvoSetup-arm64.exe $(Sum $files['KuvoSetup-arm64.exe'])"
    Run good 0 "Opening Kuvo's setup" $x64
    Same ($site.asked -join ' ') 'KuvoSetup-x64.exe' 'It asked for other files'
    Run good 0 "Opening Kuvo's setup" $arm64 @{ processor = 'ARM64' }
    'ok   the setup for this PC''s processor is downloaded, checked and opened, and gone after'

    Run byte 1 "isn't the file Kuvo published" ''
    Run more 1 "isn't the file Kuvo published" ''
    Run cut 1 'cut short' ''
    Run gone 1 "didn't hand out" ''
    Run proxy 1 'asks for a sign-in' ''
    Run offline 1 'Check that this PC is online' ''
    'ok   a changed, longer, cut or missing download, or no network, opens nothing and leaves nothing'

    Run good 1 'needs Windows 11' '' @{ build = '19045' }
    Run good 1 "doesn't run on this processor (x86)" '' @{ processor = 'x86' }
    Same $site.asked.Count 0 'It downloaded something all the same'
    Run good 1 "Windows didn't open Kuvo's setup" '' @{ refuses = $true }
    'ok   an older Windows, another processor and a refusal by Windows are said'

    # Stopped in the middle, and what a closed window left days ago.
    $old = New-Item -ItemType Directory (Join-Path $base 'kuvo-install-old'); $old.LastWriteTimeUtc = [DateTime]::UtcNow.AddDays(-2)
    Run good 0 "Opening Kuvo's setup" $x64
    'ok   what a run that was closed left is cleared by the next'

    # Cut short at any place, it's an error and runs nothing. (The last bytes one by one.)
    $pc.said = @(); $pc.opened = @(); $site.asked.Clear()
    $good = $site.scripts['good']; $end = $good.TrimEnd().Length
    $start = $good.IndexOf("`n& {") + 2
    foreach ($at in @(for ($i = $start; $i -lt $end; $i += 211) { $i }) + @(($end - 40)..($end - 1))) {
        $failed = $false
        try { Invoke-Expression $good.Substring(0, $at) } catch { $failed = $true }
        if (-not $failed -or $pc.said -or $pc.opened -or $site.asked.Count) { throw "Cut at $at, it did something" }
    }
    'ok   a script that''s cut short runs nothing'
} finally {
    $listener.Close()
    $server.Dispose()
    foreach ($name in $before.Keys) { Set-Item "env:$name" $before[$name] }
    Remove-Item -LiteralPath $base -Recurse -Force
}
"All of it, in PowerShell $($PSVersionTable.PSVersion)."
