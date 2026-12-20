# Sign copies before packing. Only the public thumbprint crosses SSH.
param(
    [ValidatePattern('^(unsigned|[0-9a-fA-F]{40})$')][string]$Certificate = 'unsigned',
    [string[]]$Files,
    [switch]$Native,
    [switch]$Check
)
$ErrorActionPreference = 'Stop'
if ($Certificate -eq 'unsigned') {
    Write-Output 'Windows signing skipped. No certificate configured (KUVO_WIN_CERT_SHA1).'
    return
}
$cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$Certificate"
if (!$cert.HasPrivateKey -or $cert.NotBefore -gt (Get-Date) -or $cert.NotAfter -le (Get-Date)) {
    throw 'Windows signing needs a current certificate with its private key.'
}
$tool = (Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (!$tool) {
    $tool = (Get-Item "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" |
        Sort-Object FullName -Descending | Select-Object -First 1).FullName
}
if (!$tool) { throw 'Install SignTool from the Windows SDK.' }
if ($Check) { return }
if ($Native) {
    $Files = 'kuvo-box.exe','kuvo-keeper.exe','kuvo-starter.exe','libunwind.dll' |
        ForEach-Object { Join-Path $PSScriptRoot $_ }
}
if (!$Files) { throw 'No Windows files to sign.' }
foreach ($file in $Files) {
    & $tool sign /sha1 $Certificate /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $file
    if ($LASTEXITCODE -ne 0) { throw "Cannot sign $file" }
    & $tool verify /pa /tw $file
    if ($LASTEXITCODE -ne 0) { throw "Cannot verify $file" }
    $signature = Get-AuthenticodeSignature -LiteralPath $file
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $Certificate) {
        throw "Unexpected Windows signature on $file"
    }
}
