# Starts a script as the test account, with a desktop to open windows on, and waits for it. This is the
# one part that knows whose desktop that is.
#
# Now it's the build account's own: its programs run there as the test account, with that account's own
# profile, registry, Credential Manager and Start menu folder. That account isn't signed in to Windows
# itself, though, so Task Scheduler won't start its sign-in task (steps.ps1 starts what the task
# would), and the Start menu and Settings on the screen are the build account's. Give the test account
# a session of its own here, as another -Session, and steps.ps1 runs in it unchanged (with -SignedIn),
# the task starting by itself.
#
#   session.ps1 <folder> <script> [arguments]   the folder account.ps1 made; the script's output goes
#                                               to <folder>\shared\steps.log, its exit status is this one's
param([string]$Folder, [string]$Script, [string]$Arguments = '', [ValidateSet('desktop')][string]$Session = 'desktop', [int]$Minutes = 40)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$shared = "$Folder\shared"
Remove-Item "$shared\steps.log", "$shared\steps.exit" -ErrorAction SilentlyContinue
Copy-Item $Script "$shared\steps-run.ps1" -Force

# A task of this run's, in the desktop session the build account is signed in to: it only starts the
# script as the test account.
$start = @"
`$account = Get-Content -Raw '$Folder\account.json' | ConvertFrom-Json
`$credential = New-Object Management.Automation.PSCredential("`$env:COMPUTERNAME\`$(`$account.name)", (ConvertTo-SecureString `$account.password -AsPlainText -Force))
Start-Process powershell.exe -Credential `$credential -LoadUserProfile -WindowStyle Hidden -WorkingDirectory '$shared' -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File "$shared\run.ps1"'
"@
Set-Content "$Folder\start.ps1" $start -Encoding UTF8
# (The script's own end is noted, whatever ended it.)
Set-Content "$shared\run.ps1" -Encoding UTF8 @"
`$ErrorActionPreference = 'Continue'
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File '$shared\steps-run.ps1' $Arguments *> '$shared\steps.log'
Set-Content '$shared\steps.exit' `$LASTEXITCODE
"@
$name = 'Kuvo setup test'
$action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$Folder\start.ps1`""
Register-ScheduledTask -TaskName $name -Action $action -Principal (New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive) -Force | Out-Null
try {
    Start-ScheduledTask -TaskName $name
    $until = (Get-Date).AddMinutes($Minutes)
    while (!(Test-Path "$shared\steps.exit")) {
        if ((Get-Date) -gt $until) { throw "The steps didn't end in $Minutes minutes." }
        if (!(Test-Path "$shared\steps.log") -and (Get-Date) -gt $until.AddMinutes(1 - $Minutes)) { throw 'The steps never started: is the build account signed in at the PC?' }
        Start-Sleep -Milliseconds 500
    }
} finally {
    Unregister-ScheduledTask -TaskName $name -Confirm:$false
    if (Test-Path "$shared\steps.log") { Get-Content "$shared\steps.log" }
}
exit [int](Get-Content "$shared\steps.exit")
