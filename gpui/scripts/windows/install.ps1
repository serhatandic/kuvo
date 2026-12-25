# Installs Kuvo on Windows 11, for the person running it and without an administrator:
#
#   irm https://kuvo.run/install.ps1 | iex
#
# It downloads Kuvo's setup for this PC, checks it and opens it. Where Kuvo is installed already, the
# setup updates or repairs it, and asks before it goes back to an older one.
#
# Each release publishes its own copy of this script, with its version and its setups' SHA-256 written
# in it (scripts/windows-installer.py), so a file that isn't the one published is never run. It changes
# no setting of the PC's. For Windows PowerShell 5.1 and PowerShell 7, in ASCII alone: 5.1 reads a
# script from the web in another encoding.
#
# All of it is one block: a download of this script that's cut short is an error, and runs nothing. It
# never calls exit, which would close the window it was pasted into: $LASTEXITCODE is 0 or 1 after it.
& {
    $ErrorActionPreference = 'Stop'
    $version = '@VERSION@'
    $from = '@FROM@'
    $setups = @{
        x64 = @{ sum = '@SUM_X64@'; bytes = [long]'@BYTES_X64@' }
        arm64 = @{ sum = '@SUM_ARM64@'; bytes = [long]'@BYTES_ARM64@' }
    }
    # What a person is told where it stops: set by Stop-Here, and read at the end.
    $told = @{ words = $null }
    function Stop-Here([string]$Words) {
        $told.words = $Words
        throw $Words
    }
    # Waits for a task so that Ctrl-C still works; whether it ended within the seconds given.
    function Wait-Task($Task, [int]$Seconds) {
        $until = [DateTime]::UtcNow.AddSeconds($Seconds)
        while (-not $Task.AsyncWaitHandle.WaitOne(200)) {
            if ([DateTime]::UtcNow -gt $until) { return $false }
        }
        return $true
    }
    # Downloads $Name into $File: exactly $Bytes of it, or it stops.
    function Save-Setup([string]$Name, [string]$File, [long]$Bytes) {
        $site = ([Uri]$from).Host
        $unreachable = "Kuvo couldn't be downloaded. Check that this PC is online and reaches $site, then run this again. Nothing was installed."
        $request = [Net.WebRequest]::Create("$from/$Name")
        $response = $null; $body = $null; $out = $null
        $there = [long]0
        try {
            $asked = $request.GetResponseAsync()
            if (-not (Wait-Task $asked 30)) { Stop-Here $unreachable }
            if ($asked.IsFaulted) {
                $why = $asked.Exception.InnerException
                if ("$why" -match '\b407\b') { Stop-Here 'Your network asks for a sign-in before it lets this through (its proxy does). Sign in there, then run this again. Nothing was installed.' }
                if ($why -is [Net.WebException] -and $why.Response) { Stop-Here "$site answered, but didn't hand out Kuvo's download. Run this again in a while. Nothing was installed." }
                Stop-Here $unreachable
            }
            $response = $asked.Result
            if (([Uri]$from).Scheme -eq 'https' -and $response.ResponseUri.Scheme -ne 'https') { Stop-Here $unreachable }
            $body = $response.GetResponseStream()
            try { $out = [IO.File]::Create($File) } catch { Stop-Here "Kuvo's download couldn't be written into $(Split-Path $File). Nothing was installed." }
            $buffer = New-Object byte[] 262144
            $shown = [DateTime]::MinValue
            while ($there -le $Bytes) {
                $reading = $body.ReadAsync($buffer, 0, $buffer.Length)
                if (-not (Wait-Task $reading 60) -or $reading.IsFaulted -or $reading.IsCanceled) { break }
                $read = $reading.Result
                if ($read -eq 0) { break }
                try { $out.Write($buffer, 0, $read) } catch { Stop-Here "Kuvo's download couldn't be written to this PC's disk. Free up some space, then run this again. Nothing was installed." }
                $there += $read
                if (([DateTime]::UtcNow - $shown).TotalMilliseconds -gt 500) {
                    $shown = [DateTime]::UtcNow
                    Write-Progress -Activity "Downloading Kuvo $version" -Status "$([Math]::Floor($there / 1e6)) of $([Math]::Ceiling($Bytes / 1e6)) MB" -PercentComplete ([Math]::Min(100, 100 * $there / $Bytes))
                }
            }
        } finally {
            Write-Progress -Activity "Downloading Kuvo $version" -Completed
            $request.Abort()
            foreach ($open in $out, $body, $response) { if ($open) { try { $open.Dispose() } catch { } } }
        }
        if ($there -lt $Bytes) { Stop-Here 'The download was cut short, so it was thrown away. Run this again. Nothing was installed.' }
    }
    function Get-Sum([string]$File) {
        $sha = [Security.Cryptography.SHA256]::Create()
        $open = [IO.File]::OpenRead($File)
        try { return [BitConverter]::ToString($sha.ComputeHash($open)).Replace('-', '').ToLowerInvariant() } finally { $open.Dispose(); $sha.Dispose() }
    }

    $work = $null
    try {
        if ($env:OS -ne 'Windows_NT') { Stop-Here 'This installs Kuvo on Windows. Kuvo for other systems is at https://kuvo.run/download.' }
        if ($ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage') { Stop-Here "This PC's rules don't let this script run in PowerShell. Download Kuvo from https://kuvo.run/download instead." }
        $build = [int](Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').CurrentBuildNumber
        if ($build -lt 22000) { Stop-Here 'Kuvo needs Windows 11, and this PC has an older Windows. Nothing was downloaded or installed.' }
        # (The PC's own processor: an x64 PowerShell on an ARM64 PC is told it's on x64.)
        $processor = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment').PROCESSOR_ARCHITECTURE
        switch ($processor) {
            'AMD64' { $kind = 'x64' }
            'ARM64' { $kind = 'arm64' }
            default { Stop-Here "Kuvo doesn't run on this processor ($processor). It needs a 64-bit Intel, AMD or ARM one." }
        }
        $setup = $setups[$kind]

        $temp = [IO.Path]::GetTempPath()
        # (What a window closed in the middle left there, days ago.)
        Get-ChildItem -LiteralPath $temp -Filter 'kuvo-install-*' -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.LastWriteTimeUtc -lt [DateTime]::UtcNow.AddDays(-1) } |
            Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
        $work = Join-Path $temp "kuvo-install-$([Guid]::NewGuid().ToString('N'))"
        try { $null = New-Item -ItemType Directory -Path $work } catch { Stop-Here "Kuvo couldn't make a folder in $temp for its download. Nothing was installed." }

        Write-Host "Downloading Kuvo $version ($([Math]::Ceiling($setup.bytes / 1e6)) MB)..."
        # (A program's name only once it's checked: what's left of a download never runs.)
        $part = Join-Path $work 'download.part'
        Save-Setup "KuvoSetup-$kind.exe" $part $setup.bytes
        if ((Get-Sum $part) -ne $setup.sum) { Stop-Here "The download isn't the file Kuvo published, so it was thrown away. Nothing was installed. Run this again; if it happens again, please tell us: https://github.com/serhatandic/kuvo/issues" }
        $program = Join-Path $work "KuvoSetup-$kind.exe"
        [IO.File]::Move($part, $program)

        Write-Host "Opening Kuvo's setup. It goes on in its own window."
        # (From the account's own folder: 5.1 takes a [ in the window's folder for a pattern, and fails.)
        try { $running = Start-Process -FilePath $program -WorkingDirectory $env:USERPROFILE -PassThru } catch { Stop-Here "Windows didn't open Kuvo's setup, so nothing was installed. It says: $($_.Exception.Message)" }
        # (Not -Wait: that waits for Kuvo too, which the setup opens.)
        while (-not $running.WaitForExit(200)) { }
        $global:LASTEXITCODE = 0
    } catch {
        $words = $told.words
        if (-not $words) { $words = "Kuvo couldn't be installed: $($_.Exception.Message)" }
        Write-Host $words -ForegroundColor Red
        $global:LASTEXITCODE = 1
    } finally {
        # (A virus scanner may hold the setup for a moment after it ends.)
        for ($try = 0; $work -and $try -lt 20 -and (Test-Path -LiteralPath $work); $try++) {
            if ($try) { Start-Sleep -Milliseconds 250 }
            Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}
