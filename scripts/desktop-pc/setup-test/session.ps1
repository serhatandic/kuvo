# Starts a script as the test account, with a desktop to open windows on, and waits for it. This is the
# one part that knows whose desktop that is (-Session):
#
#   desktop   the build account's own: its programs run there as the test account, with that account's
#             own profile, registry, Credential Manager and Start menu folder. That account isn't signed
#             in to Windows itself, though, so Task Scheduler won't start its sign-in task (steps.ps1
#             starts what the task would), and the Start menu and Settings on the screen are the build
#             account's. This is what test-windows-setup.sh uses.
#   own       the test account's: it's signed in to Windows already (over Remote Desktop, say, which
#             nothing here turns on). Kuvo's task starts by itself, and steps.ps1 is told so. Only on a
#             PC that can be thrown away: deleting an account that signed in made Windows drop other
#             accounts' app rules from its firewall (rules.ps1).
#
#   session.ps1 <folder> <script>   the folder account.ps1 made; the script runs in <folder>\shared, its
#                                   output goes to steps.log there, and its exit status is this one's
param([string]$Folder, [string]$Script, [ValidateSet('desktop', 'own')][string]$Session = 'desktop', [int]$Minutes = 40)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$shared = "$Folder\shared"
Remove-Item "$shared\steps.log", "$shared\steps.exit" -ErrorAction SilentlyContinue
Copy-Item $Script "$shared\steps-run.ps1" -Force

# A task of this run's. In the session the build account is signed in to, it only starts the script as
# the test account; in the test account's own, it's the script.
$start = @"
`$account = Get-Content -Raw '$Folder\account.json' | ConvertFrom-Json
`$credential = New-Object Management.Automation.PSCredential("`$env:COMPUTERNAME\`$(`$account.name)", (ConvertTo-SecureString `$account.password -AsPlainText -Force))
Start-Process powershell.exe -Credential `$credential -LoadUserProfile -WindowStyle Hidden -WorkingDirectory '$shared' -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File "$shared\run.ps1"'
"@
Set-Content "$Folder\start.ps1" $start -Encoding UTF8
# (The script's own end is noted, whatever ended it.)
Set-Content "$shared\run.ps1" -Encoding UTF8 @"
`$ErrorActionPreference = 'Continue'
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File '$shared\steps-run.ps1'$(if ($Session -eq 'own') { ' -SignedIn' }) *> '$shared\steps.log'
Set-Content '$shared\steps.exit' `$LASTEXITCODE
"@
$name = 'Kuvo setup test'
$runs, $as = "$Folder\start.ps1", $env:USERNAME
if ($Session -eq 'own') { $runs, $as = "$shared\run.ps1", (Get-Content -Raw "$Folder\account.json" | ConvertFrom-Json).name }
$action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$runs`""
Register-ScheduledTask -TaskName $name -Action $action -Principal (New-ScheduledTaskPrincipal -UserId $as -LogonType Interactive) -Force | Out-Null
try {
    Start-ScheduledTask -TaskName $name
    $until = (Get-Date).AddMinutes($Minutes)
    while (!(Test-Path "$shared\steps.exit")) {
        if ((Get-Date) -gt $until) { throw "The steps didn't end in $Minutes minutes." }
        if (!(Test-Path "$shared\steps.log") -and (Get-Date) -gt $until.AddMinutes(1 - $Minutes)) { throw "The steps never started: is $as signed in at the PC?" }
        Start-Sleep -Milliseconds 500
    }
} finally {
    Unregister-ScheduledTask -TaskName $name -Confirm:$false
    if (Test-Path "$shared\steps.log") { Get-Content "$shared\steps.log" }
}
exit [int](Get-Content "$shared\steps.exit")
