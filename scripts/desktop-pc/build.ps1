param([ValidateSet('windows-x64','windows-arm64','linux-x64','linux-arm64')][string]$Target, [ValidatePattern('^[0-9a-f]{40}$')][string]$Commit, [ValidateSet('0','1')][string]$Clean, [ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$')][string]$Version)
$ErrorActionPreference = 'Stop'
if ($env:USERNAME -ne 'kuvo') { throw 'Use the kuvo build account' }
$base = Join-Path $env:USERPROFILE '.kuvo-code\desktop-build'
$out = Join-Path $base "$Target-$Commit"
New-Item -ItemType Directory -Force $out | Out-Null
$timer = [Diagnostics.Stopwatch]::StartNew()
if ($Target -like 'linux-*') {
    $unixBase = (& wsl.exe -d Ubuntu-kuvo-build -u kuvo -- wslpath -u ($base.Replace('\','/'))).Trim()
    if ($LASTEXITCODE -ne 0) { throw 'Cannot reach Ubuntu-kuvo-build' }
    & wsl.exe -d Ubuntu-kuvo-build -u kuvo -- bash "$unixBase/build-linux.sh" $unixBase $Target $Commit $Clean $Version
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    $source = Join-Path $base "source-$Target"
    $stamp = Join-Path $source '.commit'
    if (!(Test-Path $stamp) -or (Get-Content $stamp -Raw).Trim() -ne $Commit) {
        if (Test-Path $source) { Remove-Item -LiteralPath $source -Recurse -Force }
        New-Item -ItemType Directory $source | Out-Null
        & tar.exe -xzf "$base\source.tar.gz" -C $source
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        Set-Content -LiteralPath $stamp -Value $Commit
    }
    $env:CARGO_HOME = "$base\cargo"
    $env:RUSTUP_HOME = "$base\rustup"
    $env:Path = "$env:CARGO_HOME\bin;$env:Path"
    $env:CARGO_TARGET_DIR = "$base\cache-$Target"
    $env:KUVO_APP_VERSION = $Version
    $env:CARGO_PROFILE_RELEASE_STRIP = 'symbols'
    $env:CARGO_INCREMENTAL = '0'
    if ($Target -eq 'windows-arm64') {
        $arch = 'x64_arm64'; $triple = 'aarch64-pc-windows-msvc'
        # Some native dependencies use Clang for ARM64 assembly, alongside the MSVC linker.
        $llvm = @("$base\vs\VC\Tools\Llvm\x64\bin", "$base\vs\VC\Tools\Llvm\bin") | Where-Object { Test-Path "$_\clang.exe" } | Select-Object -First 1
        if (!$llvm) { throw 'Install the Visual Studio C++ Clang Compiler component for ARM64 builds.' }
        $env:Path = "$llvm;$env:Path"
    }
    else { $arch = 'x64'; $triple = 'x86_64-pc-windows-msvc' }
    if ($Clean -eq '1' -and (Test-Path $env:CARGO_TARGET_DIR)) { Remove-Item -LiteralPath $env:CARGO_TARGET_DIR -Recurse -Force }
    $vcvars = "$base\vs\VC\Auxiliary\Build\vcvarsall.bat"
    if (!(Test-Path $vcvars)) { throw "MSVC build tools missing: $vcvars" }
    Push-Location "$source\gpui"
    try {
        # GPUI's build script calls fxc from the Windows SDK; vcvarsall makes it available.
        & cmd.exe /d /c "call `"$vcvars`" $arch && where fxc && cargo build --locked --release -p kuvo --bin kuvo --target $triple"
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        Copy-Item "$env:CARGO_TARGET_DIR\$triple\release\kuvo.exe" "$out\kuvo.exe" -Force
    } finally { Pop-Location }
}
Write-Output "Build seconds: $($timer.Elapsed.TotalSeconds)"
