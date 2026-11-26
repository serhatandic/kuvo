param([string]$run, [string]$tools)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$active = @(Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('kuvo-box.exe','node.exe','bun.exe','opencode.exe') })
if ($active.Count) { $active | Select-Object ProcessId,Name | Format-Table; throw 'Another native test process is running.' }
$system = Join-Path $env:SystemRoot 'System32'
$repo = Join-Path $run 'repo'
$pins = Get-Content -Raw -LiteralPath "$repo\.windows-checks\pins.json" | ConvertFrom-Json

# Only OS variables needed to load native executables survive. No user tokens, agent paths,
# SSH sockets, KUVO_* settings, or per-user tool configuration reach the tests.
foreach ($name in [Environment]::GetEnvironmentVariables().Keys) {
    if ($name -notin @('SystemRoot', 'SystemDrive', 'windir', 'ComSpec', 'PATHEXT')) {
        [Environment]::SetEnvironmentVariable($name, $null, 'Process')
    }
}
$env:PATH = $system
$homeDir = Join-Path $run 'home'
$env:WINDOWS_TEST_HOME = $homeDir
# This PC's designated disposable account. A host override still has to log on as this account.
$env:KUVO_TEST_DISPOSABLE_ACCOUNT = 'kuvo'
$env:HOME = $homeDir
$env:USERPROFILE = $homeDir
$env:APPDATA = Join-Path $homeDir 'appdata'
$env:LOCALAPPDATA = Join-Path $homeDir 'localdata'
$env:TEMP = Join-Path $homeDir 'temp'
$env:TMP = $env:TEMP
$env:TMPDIR = $env:TEMP
$env:KUVO_CONFORMANCE_TMP = Join-Path $run 't'
$env:XDG_CONFIG_HOME = Join-Path $homeDir 'config'
$env:XDG_CACHE_HOME = Join-Path $homeDir 'cache'
$env:XDG_DATA_HOME = Join-Path $homeDir 'data'
$env:XDG_STATE_HOME = Join-Path $homeDir 'state'
$env:XDG_RUNTIME_DIR = Join-Path $homeDir 'runtime'
$env:BUN_INSTALL_CACHE_DIR = Join-Path $env:XDG_CACHE_HOME 'bun'
$env:BUN_RUNTIME_TRANSPILER_CACHE_PATH = '0'
$env:npm_config_cache = Join-Path $env:XDG_CACHE_HOME 'npm'
$env:UV_CACHE_DIR = Join-Path $env:XDG_CACHE_HOME 'uv'
foreach ($dir in @($env:APPDATA, $env:LOCALAPPDATA, $env:TEMP, $env:KUVO_CONFORMANCE_TMP, $env:XDG_CONFIG_HOME, $env:XDG_CACHE_HOME, $env:XDG_DATA_HOME, $env:XDG_STATE_HOME, $env:XDG_RUNTIME_DIR)) {
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
}

function Ensure-Directory($dir) {
    if (!(Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    if ((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Refusing linked directory: $dir"
    }
}

Ensure-Directory $tools
function Install-Tool($name, $version, $url, $sha, $top) {
    $target = Join-Path $tools "$name-$version"
    if (Test-Path -LiteralPath $target) {
        Ensure-Directory $target
    } else {
        $archive = Join-Path $run "$name.zip"
        & "$system\curl.exe" -q -fsSL $url -o $archive
        if ($LASTEXITCODE -ne 0) { throw "$name download failed ($LASTEXITCODE)." }
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $sha) {
            throw "Wrong SHA256 for $name $version."
        }
        & "$system\tar.exe" -xf $archive -C $run
        if ($LASTEXITCODE -ne 0) { throw "$name extraction failed ($LASTEXITCODE)." }
        try { [IO.Directory]::Move((Join-Path $run $top), $target) } catch {
            if (!(Test-Path -LiteralPath $target)) { throw }
            Ensure-Directory $target
        }
        Remove-Item -LiteralPath $archive
    }
    $binary = Join-Path $target "$name.exe"
    $file = Get-Item -LiteralPath $binary -Force
    if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Refusing linked runtime: $binary"
    }
    return $binary
}

# Only one run may own the account's credential baseline at a time.
$lock = [IO.File]::Open((Join-Path $tools '.native-run.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
$status = 1
$baselineEmpty = $false
$powershell = Join-Path $system 'WindowsPowerShell\v1.0\powershell.exe'
$credentials = Join-Path $repo 'box\bridge-tests\windows-test-credentials.ps1'
$config = Join-Path $repo '.windows-checks\selection.json'
$selection = Get-Content -Raw -LiteralPath $config | ConvertFrom-Json
if ([Security.Principal.WindowsIdentity]::GetCurrent().Name.Split('\')[-1] -ine $env:KUVO_TEST_DISPOSABLE_ACCOUNT) {
    throw 'The Windows logon is not the disposable test account.'
}

try {
    # The frozen TypeScript tests can write to Credential Manager. Rust conformance
    # keeps test vaults in scratch homes and never uses that account-wide store;
    # in an SSH-only logon it may not even exist.
    if ($selection.kind -ne 'conformance') {
        # (Each its own process with Bypass: clearing the environment above drops this one's.)
        & $powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $credentials -Action check
        if ($LASTEXITCODE -eq 42) { throw 'Windows Credential Manager already holds credentials. Use an empty disposable account.' }
        if ($LASTEXITCODE -ne 0) { throw "The Credential Manager check failed ($LASTEXITCODE)." }
        $baselineEmpty = $true
    }

    $bunVersion = (Get-Content (Join-Path $repo 'box/.bun-version') -Raw).Trim()
    $nodeVersion = $pins.node.version
    $bun = Install-Tool bun $bunVersion "https://github.com/oven-sh/bun/releases/download/bun-v$bunVersion/bun-windows-x64.zip" $pins.bun.'windows-x64' 'bun-windows-x64'
    $node = Install-Tool node $nodeVersion "https://nodejs.org/dist/v$nodeVersion/node-v$nodeVersion-win-x64.zip" $pins.node.'windows-x64' "node-v$nodeVersion-win-x64"
    $git = "$env:SystemDrive\Program Files\Git"
    $env:PATH = "$(Split-Path -Parent $bun);$(Split-Path -Parent $node);$system;$(Split-Path -Parent $powershell);$git\cmd;$git\bin;$git\usr\bin"
    if ($selection.kind -eq 'conformance') { $env:PATH = "$repo\.windows-checks;$env:PATH" }
    $env:GIT_CONFIG_NOSYSTEM = '1'
    if ($selection.kind -eq 'conformance' -and (!$selection.files -or 'browser' -in $selection.files)) {
        $pin = Get-Content -Raw -LiteralPath "$repo\box\crates\kuvo_services\src\browser\install\windows.json" | ConvertFrom-Json
        $chrome = Install-Tool chrome $pin.chromium.version $pin.chromium.x86_64.url $pin.chromium.x86_64.sha256 'chrome-win64'
        $env:KUVO_CONFORMANCE_CHROME_BUILD = Split-Path -Parent $chrome
        Set-Content -LiteralPath "$env:KUVO_CONFORMANCE_CHROME_BUILD\chromium-version" -Value $pin.chromium.version -Encoding Ascii
        # Chrome's AppContainer processes must read/execute the extracted public build.
        # This fixture never carries the browser's profile or downloads.
        foreach ($sid in @(
            'S-1-15-3-1024-3424233489-972189580-2057154623-747635277-1604371224-316187997-3786583170-1043257646',
            'S-1-15-3-1024-2302894289-466761758-1166120688-1039016420-2430351297-4240214049-4028510897-3317428798'
        )) {
            & "$system\icacls.exe" $env:KUVO_CONFORMANCE_CHROME_BUILD /grant:r "*${sid}:(OI)(CI)(RX)" /T /Q
            if ($LASTEXITCODE -ne 0) { throw 'Chrome fixture ACL could not be prepared.' }
        }
    }
    Set-Location -LiteralPath "$repo\box"
    & $powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$repo\.windows-checks\job.ps1" $node "$repo\.windows-checks\run.mjs" $config
    $status = $LASTEXITCODE
    $left = @(Get-CimInstance Win32_Process | Where-Object {
        $_.ProcessId -ne $PID -and $_.CommandLine -and $_.CommandLine.Contains($run) -and
        $_.Name -in @('kuvo-box.exe','node.exe','bun.exe','chrome.exe','opencode.exe')
    })
    if ($left.Count) {
        $left | Select-Object ProcessId,Name | Format-Table
        throw 'A test process remained after its job closed.'
    }
} finally {
    try {
        if ($baselineEmpty) {
            try {
                $removed = & $powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $credentials -Action clear
                if ($LASTEXITCODE -ne 0) { throw "exit $LASTEXITCODE" }
                Write-Output "Credential Manager: removed $removed run entries."
            } catch {
                Write-Output "Credential Manager cleanup failed: $_"
                if ($status -eq 0) { $status = 1 }
            }
        }
    } finally {
        $lock.Dispose()
    }
}
exit $status
