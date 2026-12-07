# The firewall rules Windows keeps for each account's apps. Deleting an account that signed in to Windows
# itself made Windows drop other accounts' rules too, so the test looks: before its account is made, and
# after it's gone. It only reads.
#
#   rules.ps1 save <file>      writes them down
#   rules.ps1 compare <file>   says which of those are gone, and ends with 1 where one is
param([ValidateSet('save', 'compare')][string]$What, [string]$File)
$ErrorActionPreference = 'Stop'
$policy = 'HKLM:\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy'
# (An app's rules name its package. A desktop program makes its own again under another name, as it likes.)
$now = foreach ($place in 'FirewallRules', 'RestrictedServices\AppIso\FirewallRules') {
    $key = Get-Item "$policy\$place"
    foreach ($name in $key.GetValueNames()) { if ($key.GetValue($name) -like '*|PFN=*') { "$place`t$name`t$($key.GetValue($name))" } }
}
if (!$now) { throw 'No app has a firewall rule: they are kept somewhere else now.' }
if ($What -eq 'save') { [IO.File]::WriteAllLines($File, [string[]]$now); exit 0 }

$there = [Collections.Generic.HashSet[string]]::new([string[]]($now | ForEach-Object { $_.Substring(0, $_.LastIndexOf("`t")) }))
$gone = @([IO.File]::ReadAllLines($File) | ForEach-Object { $_.Substring(0, $_.LastIndexOf("`t")) } | Where-Object { !$there.Contains($_) })
if (!$gone) { 'Other accounts'' app rules in the firewall are all there.'; exit 0 }
"Windows dropped $($gone.Count) firewall rules of other accounts' apps with the test account ($File has them whole):"
$gone | ForEach-Object { "  $($_.Split("`t")[1])" }
'In each of those accounts, Add-AppxPackage -DisableDevelopmentMode -Register <the app''s AppxManifest.xml> makes an app''s rules again.'
exit 1
