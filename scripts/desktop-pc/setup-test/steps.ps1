# The setup test itself, run as its own Windows account (session.ps1): KuvoSetup installs, opens,
# repairs, updates and refuses to go back; a turn finishes and a link opens the app; the uninstall
# keeps or erases Kuvo's data and leaves nothing else; what works without Kuvo stays.
#
# Everything is real but the coding agent: a stand-in Codex in its usual place, with a made-up sign-in.
# What an uninstall leaves is found by looking for Kuvo, in every file, registry key, sign-in task,
# credential and Start menu entry of the account, before and after.
#
# Beside it are KuvoSetup.exe, the one to test, and maybe KuvoSetup-newer.exe, of a newer version: it's
# updated to, and the first then refuses to go back.
#
#   -SignedIn  the account has its own desktop session, so its sign-in task starts by itself
param([switch]$SignedIn)
$Setup = "$PSScriptRoot\KuvoSetup.exe"
$Newer = if (Test-Path "$PSScriptRoot\KuvoSetup-newer.exe") { "$PSScriptRoot\KuvoSetup-newer.exe" }
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
if ($env:USERNAME -ne 'kuvo-setup-test') { throw "Run this as the test's own account, never as $env:USERNAME." }
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$kuvo = "$env:USERPROFILE\.kuvo-code"
$app = "$env:LOCALAPPDATA\Programs\Kuvo"
$entry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\run.kuvo.code'
$links = 'HKCU:\Software\Classes\kuvo-code\shell\open\command'
$shortcut = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Kuvo.lnk"

Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class Windows {
    delegate bool Each(IntPtr window, IntPtr nothing);
    [DllImport("user32.dll")] static extern bool EnumWindows(Each each, IntPtr nothing);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint id);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int most);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint message, IntPtr w, IntPtr l);
    public static List<string> Of(uint id) {
        var titles = new List<string>();
        EnumWindows((window, nothing) => { uint own; GetWindowThreadProcessId(window, out own); if (own == id && IsWindowVisible(window)) { var text = new StringBuilder(256); GetWindowText(window, text, 256); titles.Add(text.ToString()); } return true; }, IntPtr.Zero);
        return titles;
    }
    // As its close button closes it.
    public static void Close(uint id) {
        EnumWindows((window, nothing) => { uint own; GetWindowThreadProcessId(window, out own); if (own == id && IsWindowVisible(window)) PostMessage(window, 0x10, IntPtr.Zero, IntPtr.Zero); return true; }, IntPtr.Zero);
    }
}
'@
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Credentials {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct Credential { public uint Flags, Type; public string Name, Comment; public long Written; public uint Size; public IntPtr Secret; public uint Persist, Attributes; public IntPtr More; public string Alias, User; }
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CredWriteW(ref Credential credential, uint flags);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CredReadW(string name, uint type, uint flags, out IntPtr credential);
    [DllImport("advapi32.dll")] static extern void CredFree(IntPtr credential);
    public static void Keep(string name) {
        var secret = Marshal.StringToHGlobalUni("stand-in");
        var credential = new Credential { Type = 1, Name = name, User = "stand-in", Secret = secret, Size = 16, Persist = 2 };
        bool kept = CredWriteW(ref credential, 0); int error = Marshal.GetLastWin32Error();
        Marshal.FreeHGlobal(secret);
        if (!kept) throw new System.ComponentModel.Win32Exception(error);
    }
    public static bool Has(string name) { IntPtr found; if (!CredReadW(name, 1, 0, out found)) return false; CredFree(found); return true; }
}
'@

function Until([string]$What, [scriptblock]$Is, [int]$Seconds = 60) {
    $until = (Get-Date).AddSeconds($Seconds)
    do {
        $found = & $Is
        if ($found) { return $found }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $until)
    throw "Waited $Seconds seconds for: $What"
}
function Same($Got, $Wanted, [string]$What) { if ("$Got" -cne "$Wanted") { throw "$What`n  got:    $Got`n  wanted: $Wanted" } }
function Step([string]$Name, [scriptblock]$Do) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $said = & $Do
    "ok   $Name ($([int]$timer.Elapsed.TotalSeconds) s)$(if ($said) { ": $said" })"
}

# The programs of the app's that run, and its one with a window.
function Running { @(Get-CimInstance Win32_Process | Where-Object { "$($_.ExecutablePath)".StartsWith("$app\", 'OrdinalIgnoreCase') }) }
function OpenApp { Running | Where-Object { $_.Name -eq 'kuvo.exe' -and [Windows]::Of($_.ProcessId).Count } | Select-Object -First 1 }
function SetupWindow($Process) { [Windows]::Of($Process.Id) -contains 'Kuvo Setup' }

# Everything of the account's that names Kuvo: files and folders, registry keys and values, tasks and
# credentials. (Windows' own notes of which programs were run aren't an app's to clear: the setup's
# own name is in them, and theirs alone are left out. So is its list of what was opened lately, links too.)
$windowsOwn = '\\(AppCompatFlags|UserAssist|MuiCache|FeatureUsage|BagMRU|RecentDocs|BackgroundActivityModerator|SessionInfo|ApplicationAssociationToasts|RunMRU|JumplistData|TileProperties|UFH)(\\|$)'
$recent = "$env:APPDATA\Microsoft\Windows\Recent"
# (The account's own name isn't Kuvo's.)
function Names([string]$Text) { $Text.Replace('kuvo-setup-test', '') -like '*kuvo*' }
function OfKuvo {
    $found = New-Object Collections.Generic.List[string]
    # (Never through a link or a junction: some lead back into the profile.)
    $folders = New-Object Collections.Generic.Stack[string]; $folders.Push($env:USERPROFILE)
    while ($folders.Count) {
        $folder = $folders.Pop()
        foreach ($item in (Get-ChildItem -LiteralPath $folder -Force -ErrorAction SilentlyContinue)) {
            if ($item.FullName -eq $recent) { continue }
            if (Names $item.Name) { $found.Add("file $($item.FullName)"); continue }
            if ($item.PSIsContainer -and !($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { $folders.Push($item.FullName) }
        }
    }
    foreach ($line in (& reg.exe query HKCU /s /f kuvo 2>$null)) {
        if ($line -like 'HKEY_*') { $key = $line; $value = '' } elseif ($line -match '^\s+\S') { $value = $line.Trim() } else { continue }
        if ((Names "$key $value") -and $key -notmatch $windowsOwn) { $found.Add("registry $key | $value") }
    }
    foreach ($task in (Get-ScheduledTask -ErrorAction SilentlyContinue | Where-Object { (Names "$($_.TaskName) $($_.Actions.Execute)") -and "$($_.Principal.UserId) $($_.TaskName)" -match "$sid|kuvo-setup-test" })) { $found.Add("task $($task.TaskName)") }
    foreach ($line in (& cmdkey.exe /list)) { if (Names $line) { $found.Add("credential $($line.Trim())") } }
    $found | Sort-Object -Unique
}
function NothingLeft([string[]]$Before, [string[]]$But = @()) {
    $left = { @(OfKuvo | Where-Object { $_ -notin $Before -and $_ -notin $But }) }
    # (What removes the app ends after the window that asked for it.)
    try { Until 'nothing of Kuvo left' { !(& $left) } 150 | Out-Null } catch { throw "Kuvo left:`n  $((& $left) -join "`n  ")" }
}

# The account isn't signed in to Windows itself (session.ps1): what its sign-in task would start is
# started here, as the task says it, and again while the task is there and Kuvo isn't marked off.
if (!$SignedIn) {
    $tasks = Start-Job -ArgumentList $sid, $kuvo {
        param($sid, $kuvo)
        while ($true) {
            Start-Sleep -Milliseconds 500
            $task = Get-ScheduledTask -ErrorAction SilentlyContinue | Where-Object { $_.TaskName -like "Kuvo $sid *" } | Select-Object -First 1
            if (!$task -or (Test-Path "$kuvo\run\off")) { continue }
            $program = $task.Actions.Execute
            $runs = Get-CimInstance Win32_Process -Filter "Name='Kuvo.exe'" | Where-Object { $_.ExecutablePath -eq $program }
            if (!$runs -and (Test-Path $program)) { Start-Process $program -WorkingDirectory $kuvo }
        }
    }
}

# This PC's Kuvo, asked as the app asks it.
function Ask([string]$Method, [string]$Path, $Body) {
    $record = Get-Content -Raw "$kuvo\run\serve.json" | ConvertFrom-Json
    $headers = @{ Authorization = 'Basic ' + [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes("opencode:$($record.password)")); 'x-kuvo-from' = 'app'; 'x-kuvo-route-version' = '1' }
    $more = @{}
    if ($Body) { $more = @{ ContentType = 'application/json'; Body = [Text.Encoding]::UTF8.GetBytes(($Body | ConvertTo-Json -Compress -Depth 8)) } }
    Invoke-RestMethod -Method $Method "http://127.0.0.1:$($record.port)/$Path" -Headers $headers -TimeoutSec 20 @more
}
function Answers { try { (Ask GET 'kuvo/info').name } catch { $null } }
function Heard { @(Get-Content "$env:USERPROFILE\work\heard.log" -ErrorAction SilentlyContinue).Count }
# One turn, sent and finished: its agent heard it, once.
function Turn([string]$Words, [string]$Session) {
    $heard = Heard
    Ask POST "kuvo/sessions/$Session/send" @{ id = "msg_$([guid]::NewGuid().ToString('N'))"; words = $Words } | Out-Null
    Until "the turn '$Words' to finish" { $now = Ask GET "kuvo/sessions/$Session/open?limit=40"; (Heard) -gt $heard -and $now.running -eq $false -and $now.data[0].type -eq 'idle' -and $now.data[0].outcome -eq 'succeeded' } 90 | Out-Null
    Same (Heard) ($heard + 1) 'the turns its agent heard'
    Until "nothing of '$Words' to be at work still" { @((Ask GET 'kuvo/work/background').sessions.PSObject.Properties.Name) -notcontains $Session } 20 | Out-Null
}

# The setup, run as it's clicked: its window comes, Kuvo opens, and the window goes.
function Install([string]$Program) {
    $started = Start-Process $Program -PassThru
    Until 'the setup''s window' { (SetupWindow $started) -or $started.HasExited } 30 | Out-Null
    if (!$started.WaitForExit(120000)) { throw "The setup is still open: $([Windows]::Of($started.Id) -join ', ')" }
    $open = Until 'Kuvo''s window' { OpenApp } 10
    Until 'this PC''s Kuvo to answer' { Answers } 120 | Out-Null
    $open
}
function Quietly([string]$Program, [string[]]$Arguments) {
    $said = & $Program @Arguments 2>&1 | Out-String
    @{ exit = $LASTEXITCODE; said = $said.Trim() }
}
# (A program with no console of its own is waited for only where its output is read.)
function Version { (Get-ItemProperty $entry -ErrorAction SilentlyContinue).DisplayVersion }
function IsInstalled([string]$As) {
    $said = Get-ItemProperty $entry
    Same $said.DisplayName 'Kuvo' 'Installed apps'' name'
    Same $said.Publisher 'Kuvo' 'Installed apps'' publisher'
    Same $said.DisplayVersion $As 'Installed apps'' version'
    Same $said.UninstallString "`"$app\Kuvo.exe`" --uninstall" 'what Installed apps runs'
    Same $said.DisplayIcon "$app\Kuvo.exe,0" 'Installed apps'' icon'
    $real = (Get-ChildItem $app -Recurse -File | Measure-Object Length -Sum).Sum / 1KB
    if ([math]::Abs($said.EstimatedSize - $real) -gt 1024) { throw "Installed apps says $($said.EstimatedSize) KB; the app takes $real KB." }
    Same (Get-Content "$app\current") "v_$As" 'the version the launcher opens'
    Same ((Get-ChildItem "$app\versions").Name -join ', ') "v_$As" 'the versions there'
    Same ((Get-ChildItem $app).Name -join ', ') 'versions, current, Kuvo.exe' 'the app''s folder'
    Same (Get-ItemProperty $links).'(default)' "`"$app\Kuvo.exe`" `"%1`"" 'what opens links'
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
    Same $link.TargetPath "$app\Kuvo.exe" 'what the Start menu opens'
    if (!(Get-ScheduledTask | Where-Object { $_.TaskName -like "Kuvo $sid *" })) { throw 'Kuvo has no sign-in task.' }
}

# What Credential Manager keeps. Kuvo's own: the app's key, which it makes once it knows another
# computer, and the sign-in of a Codex account Kuvo added, where Codex is told to keep it there (named
# after its folder). The account's own Codex sign-in is kept the same way, and isn't Kuvo's.
function CodexKey([string]$Folder) {
    $hash = [Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes("\\?\$Folder"))
    "cli|$((-join ($hash | ForEach-Object { $_.ToString('x2') })).Substring(0, 16)).Codex Auth"
}
$appKey = "run.kuvo.code.desktop:$kuvo/link-identity"
$addedAccount = "$kuvo\agents\codex\accounts\c0ffee00"
$ownKey = CodexKey "$env:USERPROFILE\.codex"
function KeepKeys {
    New-Item -ItemType Directory -Force $addedAccount | Out-Null
    foreach ($name in $appKey, (CodexKey $addedAccount), $ownKey) { [Credentials]::Keep($name) }
}
function OnlyTheirKeyStays {
    foreach ($name in $appKey, (CodexKey $addedAccount)) { if ([Credentials]::Has($name)) { throw "Credential Manager still has $name" } }
    if (![Credentials]::Has($ownKey)) { throw 'The account''s own Codex sign-in is gone from Credential Manager.' }
}

try {
    "Windows $([Environment]::OSVersion.Version), $env:USERNAME in $env:USERPROFILE, $(if ($SignedIn) { 'in a session of its own' } else { 'on the build account''s desktop' })"
    $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($Setup).ProductVersion

    # A coding agent of the account's own: its program and its sign-in, where they'd be without Kuvo.
    $bin = "$env:USERPROFILE\.local\bin"; $codex = "$env:USERPROFILE\.codex"; $work = "$env:USERPROFILE\work"
    New-Item -ItemType Directory -Force $bin, $codex, $work | Out-Null
    $plain = [Text.UTF8Encoding]::new($false)
    [IO.File]::WriteAllText("$codex\auth.json", '{"auth_mode":"apikey","OPENAI_API_KEY":"sk-stand-in"}', $plain)
    Copy-Item "$PSScriptRoot\codex.cmd", "$PSScriptRoot\codex.ps1" $bin
    [IO.File]::WriteAllText("$work\project.txt", 'the person''s own work', $plain)
    $theirs = "$bin\codex.cmd", "$bin\codex.ps1", "$codex\auth.json", "$work\project.txt"
    $own = (Get-FileHash $theirs).Hash -join ' '
    $before = @(OfKuvo)

    Step 'a setup closed while it works leaves nothing' {
        $started = Start-Process $Setup -PassThru
        Until 'the setup''s window' { SetupWindow $started } 30 | Out-Null
        [Windows]::Close($started.Id)
        if (!$started.WaitForExit(60000)) { throw 'It didn''t close.' }
        if (OpenApp) { throw 'It installed and opened Kuvo all the same.' }
        NothingLeft $before
        if (Test-Path "$env:LOCALAPPDATA\Programs\Kuvo") { throw 'Its folder is there.' }
    }

    Step 'a link with a quote in it brings no arguments of its own' {
        Install $Setup | Out-Null
        Start-Process "$app\Kuvo.exe" '"kuvo-code://x" --uninstall --quiet --all-data'
        Start-Sleep -Seconds 8
        if (!(Answers) -or !(Test-Path "$kuvo\run\serve.json")) { throw 'The link removed Kuvo.' }
        $ran = Quietly "$app\Kuvo.exe" @('--uninstall', '--quiet', '--all-data')
        Same $ran.exit 0 "how it ended ($($ran.said))"
        NothingLeft $before
    }

    Step 'a setup that can''t write says why, and leaves nothing' {
        New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\Programs" | Out-Null
        Set-Content $app 'not a folder'
        $ran = Quietly $Setup '--quiet'
        Same $ran.exit 1 "how it ended ($($ran.said))"
        if ($ran.said -notlike '*Nothing was changed on this PC.*') { throw "It said: $($ran.said)" }
        Same (Get-Content $app) 'not a folder' 'the file in its way'
        Remove-Item $app
        NothingLeft $before
        $ran.said
    }

    Step 'the setup installs Kuvo and opens it, and this PC''s Kuvo runs' {
        Install $Setup | Out-Null
        IsInstalled $version
    }

    $session = (Ask POST 'kuvo/sessions' @{ folder = $work; title = 'Kept through it all'; approval = 'askFirst'; model = @{ providerID = 'codex-cli'; id = 'gpt-test' } }).session
    Step 'a turn with the account''s own coding agent finishes' { Turn 'Hello there' $session }

    Step 'a link opens no second app' {
        $open = OpenApp
        Start-Process "kuvo-code://open?session=$session"
        Start-Sleep -Seconds 3
        Same (@(Running | Where-Object Name -eq 'kuvo.exe').ProcessId -join ', ') $open.ProcessId 'the app''s processes'
    }
    Step 'a link opens the app where it''s closed' {
        [Windows]::Close((OpenApp).ProcessId)
        Until 'Kuvo to close' { !(Running) } | Out-Null
        Start-Process "kuvo-code://open?session=$session"
        Until 'Kuvo''s window' { OpenApp } | Out-Null
    }

    Step 'run again over an open Kuvo, the setup closes it, repairs it and keeps everything' {
        $earlier = (OpenApp).ProcessId
        Remove-Item "$app\versions\v_$version\box-release\boxes.json"
        $open = Install $Setup
        if ($open.ProcessId -eq $earlier) { throw 'The app that was open is still open.' }
        IsInstalled $version
        if (!(Test-Path "$app\versions\v_$version\box-release\boxes.json")) { throw 'It wasn''t repaired.' }
        Turn 'Still here' $session
    }

    if ($Newer) {
        $newest = [Diagnostics.FileVersionInfo]::GetVersionInfo($Newer).ProductVersion
        Step "updates to $newest and keeps everything" {
            Install $Newer | Out-Null
            IsInstalled $newest
            Turn 'Newer now' $session
        }
        Step 'never goes back to an older version unasked' {
            $ran = Quietly $Setup '--quiet'
            Same $ran.exit 3 "how it ended ($($ran.said))"
            IsInstalled $newest
            $ran.said
        }
    }

    $uninstall = { param([string[]]$More) $ran = Quietly "$app\Kuvo.exe" (@('--uninstall', '--quiet') + $More); Same $ran.exit 0 "how it ended ($($ran.said))"; $ran.said }
    Step 'uninstalled keeping its data, only that stays' {
        KeepKeys
        $said = & $uninstall
        NothingLeft $before "file $kuvo"
        if (!(Test-Path "$kuvo\agents\sessions\$session")) { throw 'The session isn''t there.' }
        if (Test-Path $app) { throw 'The app is still there.' }
        Same ((Get-FileHash $theirs).Hash -join ' ') $own 'the agent, its sign-in and the project'
        OnlyTheirKeyStays
        $said
    }
    Step 'installed again, the kept session goes on' {
        Install $(if ($Newer) { $Newer } else { $Setup }) | Out-Null
        Turn 'Back again' $session
    }
    Step 'uninstalled with all its data, nothing of Kuvo is left' {
        KeepKeys
        # (What it looks for is there to be found.)
        $there = @(OfKuvo | Where-Object { $_ -notin $before })
        foreach ($known in "file $app", "file $kuvo", "file $shortcut", 'registry *\Uninstall\run.kuvo.code *', 'registry *\Classes\kuvo-code\*', "task Kuvo $sid *", "task Kuvo rescue $sid *", "credential *$appKey") {
            if (!($there -like $known)) { throw "The look for what's left doesn't find $known, among:`n  $($there -join "`n  ")" }
        }
        "Kuvo's here before it's uninstalled:`n  $($there -join "`n  ")" | Out-Host
        $said = & $uninstall '--all-data'
        NothingLeft $before
        foreach ($gone in $kuvo, $app, $shortcut, $entry, $links) { if (Test-Path $gone) { throw "$gone is still there." } }
        if (Running) { throw 'Something of the app''s still runs.' }
        Same ((Get-FileHash $theirs).Hash -join ' ') $own 'the agent, its sign-in and the project'
        OnlyTheirKeyStays
        $said
    }
    if ($Newer) { 'All of it passed.' } else { 'Passed, but updating, and refusing to go back, were NOT tested: give it a newer setup too.' }
    $status = 0
} catch {
    "FAILED: $($_.Exception.Message)`n$($_.ScriptStackTrace)"
    foreach ($log in "$kuvo\run\keeper.log", "$kuvo\run\serve.log", "$kuvo\run\removal-failed.json") { if (Test-Path $log) { "--- $log"; Get-Content $log -Tail 15 } }
    "--- running: $((Get-CimInstance Win32_Process | Where-Object { "$($_.ExecutablePath)" -like "$env:USERPROFILE\*" } | ForEach-Object { "$($_.ProcessId) $($_.CommandLine)" }) -join '; ')"
    $status = 1
} finally {
    if ($tasks) { Stop-Job $tasks; Remove-Job $tasks -Force }
}
exit $status
