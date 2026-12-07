# The setup test's own Windows account, on the build host: made for one run and gone after it, with
# everything in its profile, also when the run failed. Run over SSH by the build account.
#
#   account.ps1 make <folder>     a standard account, its password in <folder>\account.json (this
#                                 account's alone to read), and <folder>\shared for both
#   account.ps1 remove <folder>   its processes, its sign-in tasks, its profile and the account go
param([ValidateSet('make', 'remove')][string]$What, [string]$Folder)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$name = 'kuvo-setup-test'

function Remove-TestAccount {
    # (What session.ps1 starts the steps with, where it was cut off.)
    Get-ScheduledTask -TaskName 'Kuvo setup test' -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$false
    $user = Get-LocalUser -Name $name -ErrorAction SilentlyContinue
    if (!$user) { return }
    $sid = $user.SID.Value
    $left = { @(Get-CimInstance Win32_Process | Where-Object { $_.ProcessId -gt 4 -and (Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid -ErrorAction SilentlyContinue).Sid -eq $sid }) }
    for ($try = 0; $try -lt 60; $try++) {
        # (Only this account's processes, by their IDs.)
        & $left | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
        $userProfile = Get-CimInstance Win32_UserProfile | Where-Object SID -eq $sid
        if (!$userProfile) { break }
        try { $userProfile | Remove-CimInstance } catch { Start-Sleep -Seconds 1 }
    }
    # (Windows' own for it are in a folder named after it.)
    Get-ScheduledTask | Where-Object { "$($_.TaskPath)$($_.TaskName)" -like "*$sid*" } | Unregister-ScheduledTask -Confirm:$false
    # (The account goes last: without it, what's left of its profile wouldn't be found again.)
    if (Get-CimInstance Win32_UserProfile | Where-Object SID -eq $sid) { throw "The test account's profile is still in use ($sid). Run this again." }
    Remove-LocalUser -SID $user.SID
}

if ($What -eq 'remove') {
    Remove-TestAccount
    if (Test-Path $Folder) { Remove-Item -LiteralPath $Folder -Recurse -Force }
    'The test account is gone.'
    exit 0
}

Remove-TestAccount
if (Test-Path $Folder) { Remove-Item -LiteralPath $Folder -Recurse -Force }
New-Item -ItemType Directory $Folder, "$Folder\shared" | Out-Null
$bytes = New-Object byte[] 24; [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$password = [Convert]::ToBase64String($bytes) + 'aA1!'
$user = New-LocalUser -Name $name -Password (ConvertTo-SecureString $password -AsPlainText -Force) -Description 'Kuvo setup test, made for one run' -AccountNeverExpires -PasswordNeverExpires
# (Users, by its SID: its name is in Windows' own language.)
Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $user
$own = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
& icacls.exe $Folder /inheritance:r /grant:r "*${own}:(OI)(CI)F" '*S-1-5-18:(OI)(CI)F' "*$($user.SID.Value):(RX)" | Out-Null
& icacls.exe "$Folder\shared" /grant "*$($user.SID.Value):(OI)(CI)F" | Out-Null
@{ name = $name; password = $password; sid = $user.SID.Value } | ConvertTo-Json | Set-Content "$Folder\account.json"
& icacls.exe "$Folder\account.json" /inheritance:r /grant:r "*${own}:F" | Out-Null
"Made $name ($($user.SID.Value))"
