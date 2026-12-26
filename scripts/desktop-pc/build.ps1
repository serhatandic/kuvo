param([ValidateSet('windows-x64','windows-arm64','linux-x64','linux-arm64')][string]$Target, [ValidatePattern('^[0-9a-f]{40}$')][string]$Commit, [ValidateSet('0','1')][string]$Clean, [ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$')][string]$Version, [ValidateSet('0','1')][string]$Setup = '0',
    [ValidatePattern('^(unsigned|[0-9a-fA-F]{40})$')][string]$Certificate = 'unsigned')
$ErrorActionPreference = 'Stop'
if ($env:USERNAME -ne 'kuvo') { throw 'Use the kuvo build account' }
$base = Join-Path $env:USERPROFILE '.kuvo-code\desktop-build'
$out = Join-Path $base "$Target-$Commit"
New-Item -ItemType Directory -Force $out | Out-Null
$timer = [Diagnostics.Stopwatch]::StartNew()
if ($Target -like 'linux-*') {
    $unixBase = (& wsl.exe -d Ubuntu-kuvo-build -u kuvo -- wslpath -u ($base.Replace('\','/'))).Trim()
    if ($LASTEXITCODE -ne 0) { throw 'Cannot reach Ubuntu-kuvo-build' }
    if ($Target -eq 'linux-arm64') {
        # The other processor's compiler and libraries, in this distro alone.
        & wsl.exe -d Ubuntu-kuvo-build -u root -- bash "$unixBase/setup-linux-arm64.sh"
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    & wsl.exe -d Ubuntu-kuvo-build -u kuvo -- bash "$unixBase/build-linux.sh" $unixBase $Target $Commit $Clean $Version
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    $source = Join-Path $base "source-$Target"
    $stamp = Join-Path $source '.commit'
    if (!(Test-Path $stamp) -or (Get-Content $stamp -Raw).Trim() -ne $Commit) {
        if (Test-Path $source) { Remove-Item -LiteralPath $source -Recurse -Force }
        New-Item -ItemType Directory $source | Out-Null
        # (-m: as new as now. With their commit's time, what changed since the last commit built here may be
        # older than that build, and Cargo would keep the old one's.)
        & tar.exe -xmzf "$base\source.tar.gz" -C $source
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        Set-Content -LiteralPath $stamp -Value $Commit
    }
    $env:CARGO_HOME = "$base\cargo"
    $env:RUSTUP_HOME = "$base\rustup"
    $env:Path = "$env:CARGO_HOME\bin;$env:Path"
    $env:CARGO_TARGET_DIR = "$base\cache-$Target"
    $env:KUVO_APP_VERSION = $Version
    $env:GITHUB_SHA = $Commit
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
        $built = "$env:CARGO_TARGET_DIR\$triple\release"
        function Build([string]$For, [string]$Cargo) {
            & cmd.exe /d /c "call `"$vcvars`" $For && where fxc && cargo build --locked --release $Cargo"
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }
        Build $arch "-p kuvo --bin kuvo --target $triple"
        Copy-Item "$built\kuvo.exe" "$out\kuvo.exe" -Force
        if ($Setup -eq '1') {
            # The setup (docs/architecture/windows-app.md): the app's version folder, packed, inside it.
            # (Packed by a program of this PC's own CPU, whichever the app is for.)
            $sign = Join-Path $PSScriptRoot 'sign.ps1'
            Build 'x64' '-p kuvo_windows_setup --bin kuvo-setup-pack'
            # The setup and its launcher run without a separate VC runtime.
            $env:RUSTFLAGS = "$env:RUSTFLAGS -C target-feature=+crt-static"
            Build $arch "-p kuvo_windows_setup --bin kuvo-launcher --target $triple"
            $app = Join-Path $out 'app'
            Copy-Item "$out\kuvo.exe" "$app\kuvo.exe" -Force
            Copy-Item "$built\kuvo-launcher.exe" "$app\launcher.exe" -Force
            & $sign -Certificate $Certificate -Files "$app\kuvo.exe", "$app\launcher.exe"
            $env:KUVO_SETUP_PAYLOAD = Join-Path $out 'app.payload'
            & "$env:CARGO_TARGET_DIR\release\kuvo-setup-pack.exe" $Version $app $env:KUVO_SETUP_PAYLOAD
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            Build $arch "-p kuvo_windows_setup --bin KuvoSetup --target $triple"
            Copy-Item "$built\KuvoSetup.exe" "$out\KuvoSetup.exe" -Force
            & $sign -Certificate $Certificate -Files "$out\KuvoSetup.exe"
            $info = (Get-Item -LiteralPath "$out\KuvoSetup.exe").VersionInfo
            if ($info.FileVersion -ne $Version -or $info.ProductVersion -ne $Version) {
                throw "KuvoSetup doesn't report $Version"
            }
        }
    } finally { Pop-Location }
}
Write-Output "Build seconds: $($timer.Elapsed.TotalSeconds)"
