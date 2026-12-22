#!/usr/bin/env pwsh
# Local merge gate: the checks CI runs, plus the ones that need this machine (Docker, devices,
# a Rustyshine checkout). Run it before opening a pull request and list the result in it.
#
#   pwsh -File scripts/check.ps1                       # fmt, clippy, Rust, Python and JVM tests, cargo deny
#   pwsh -File scripts/check.ps1 -Android              # + three preview APKs and apksigner
#   pwsh -File scripts/check.ps1 -WebOS                # + armv7 tests under qemu and the LG IPK (Docker)
#   pwsh -File scripts/check.ps1 -Interop -Rustyshine ../rustyshine [-Sunshine <path>/sunshine.exe]
#   pwsh -File scripts/check.ps1 -Linux                # + the Linux client: clippy, tests and the decoder check;
#                                                      #   the portable crates on Linux x64 and the stream crate
#                                                      #   on arm64 under QEMU (Docker)
#   pwsh -File scripts/check.ps1 -Mac                  # + cross clippy and test build for macOS arm64
#
# Steps stop at the first failure. The summary lists what ran and how long it took.
param(
    [switch]$Android,
    [switch]$WebOS,
    [switch]$Interop,
    [string]$Rustyshine,
    [string]$Sunshine,
    [switch]$SkipGradle,
    [switch]$Linux,
    # Rustyshine's builder image (scripts/release/linux-builder.Dockerfile there): Ubuntu 24.04 with
    # the Rust toolchain and the aarch64 cross compiler.
    [string]$LinuxImage = 'rustyshine-builder:local',
    [switch]$Mac,
    # The macOS SDK, Zig and signing kit Rustyshine's cross builds use.
    [string]$MacKit = "$PSScriptRoot/../../build-tools/rustyshine-mac"
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $repo
if ($IsWindows -or $env:OS -eq 'Windows_NT') {
    . (Join-Path $PSScriptRoot 'env.ps1') *> $null
}
if ($Interop -and -not $Rustyshine) { throw '-Interop requires -Rustyshine <path to the Rustyshine checkout>.' }

$results = [System.Collections.Generic.List[object]]::new()
function Invoke-Step([string]$Name, [scriptblock]$Body) {
    Write-Host "==> $Name" -ForegroundColor Cyan
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $global:LASTEXITCODE = 0
    & $Body
    $code = $global:LASTEXITCODE
    $watch.Stop()
    $results.Add([pscustomobject]@{ Step = $Name; Seconds = [math]::Round($watch.Elapsed.TotalSeconds); Result = $(if ($code) { "exit $code" } else { 'ok' }) })
    if ($code) {
        $results | Format-Table -AutoSize | Out-Host
        throw "$Name failed with exit code $code"
    }
}

function Find-AndroidSdk {
    $candidates = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT)
    if ($env:LOCALAPPDATA) { $candidates += Join-Path $env:LOCALAPPDATA 'Android/Sdk' }
    if ($HOME) { $candidates += Join-Path $HOME 'Library/Android/sdk' }
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath (Join-Path $candidate 'build-tools') -PathType Container)) { return $candidate }
    }
    return $null
}

Invoke-Step 'cargo fmt' { cargo fmt --all -- --check }
Invoke-Step 'cargo clippy (workspace, all targets)' { cargo clippy --workspace --all-targets --locked -- -D warnings }
Invoke-Step 'cargo test (workspace)' { cargo test --workspace --locked }
Invoke-Step 'python scripts/tests' { python -B -m unittest discover -s scripts/tests -q }
# Advisories, licenses and sources of every dependency (deny.toml). Rustyshine's CI pins the same version.
if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
    Invoke-Step 'cargo deny' { cargo deny --locked --log-level error check }
} else {
    Write-Warning 'cargo deny skipped: cargo install cargo-deny --version 0.20.2 --locked'
    $results.Add([pscustomobject]@{ Step = 'cargo deny'; Seconds = 0; Result = 'skipped (not installed)' })
}

$gradle = Join-Path $repo ($IsWindows -or $env:OS -eq 'Windows_NT' ? 'clients/android/gradlew.bat' : 'clients/android/gradlew')
if (-not $SkipGradle -or $Android) {
    $sdk = Find-AndroidSdk
    if (-not $sdk) { throw 'Android SDK not found. Set ANDROID_HOME or pass -SkipGradle.' }
    $env:ANDROID_HOME = $sdk
    # JVM tests and lint do not need the native libraries; -Android builds them below.
    Invoke-Step 'gradle unit tests and lint' {
        & $gradle -p clients/android --no-daemon :app:testDebugUnitTest :app:lintPreview -x :app:buildRust
    }
}

if ($Android) {
    Invoke-Step 'gradle assemblePreview (all ABIs)' { & $gradle -p clients/android --no-daemon :app:assemblePreview }
    $apksigner = Get-ChildItem -LiteralPath (Join-Path $env:ANDROID_HOME 'build-tools') -Directory |
        Sort-Object { [version]($_.Name -replace '[^0-9.].*$', '') } -Descending |
        ForEach-Object { Join-Path $_.FullName ($IsWindows -or $env:OS -eq 'Windows_NT' ? 'apksigner.bat' : 'apksigner') } |
        Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $apksigner) { throw 'apksigner not found in the Android SDK build-tools.' }
    $apks = Get-ChildItem -LiteralPath (Join-Path $repo 'clients/android/app/build/outputs/apk/preview') -Filter '*-preview.apk'
    if (-not $apks) { throw 'No preview APKs were produced.' }
    # R8 drops what only the Rust library calls unless proguard-rules.pro keeps it.
    Invoke-Step 'JNI names in the minified APKs' { python -B scripts/check-jni-names.py @($apks.FullName) }
    Invoke-Step "apksigner verify ($($apks.Count) APKs)" {
        foreach ($apk in $apks) {
            & $apksigner verify $apk.FullName
            if ($LASTEXITCODE) { return }
        }
    }
}

if ($WebOS) {
    # Not $webos: PowerShell names are case-insensitive, that is the switch itself.
    $webosBuild = Join-Path $repo 'scripts/release/build-webos.ps1'
    Invoke-Step 'webOS: armv7 tests under qemu' { & $webosBuild -Test }
    Invoke-Step 'webOS: IPK' { & $webosBuild }
}

if ($Interop) {
    Invoke-Step 'build viewer for interop' { cargo build --locked -p rustylight }
    $viewer = Join-Path $repo ($IsWindows -or $env:OS -eq 'Windows_NT' ? 'target/debug/rustylight.exe' : 'target/debug/rustylight')
    Invoke-Step 'interop: Rustyshine' {
        & (Join-Path $repo 'core/host/tests/interop/run.ps1') -Rustyshine $Rustyshine -Viewer $viewer -NativePen -BinaryClipboard
    }
    Invoke-Step 'interop: Rustyshine surround' {
        & (Join-Path $repo 'core/host/tests/interop/run.ps1') -Rustyshine $Rustyshine -Surround
    }
    Invoke-Step 'interop: Rustyshine with 5 % video loss (FEC, recovery)' {
        & (Join-Path $repo 'core/host/tests/interop/run.ps1') -Rustyshine $Rustyshine -Loss 5
    }
    if ($IsWindows -or $env:OS -eq 'Windows_NT') {
        Invoke-Step 'interop: reference invalidation at 10 % video loss' {
            & (Join-Path $repo 'core/host/tests/interop/run.ps1') -Rustyshine $Rustyshine -Rfi
        }
    }
    if ($Sunshine) {
        Invoke-Step 'interop: Sunshine' { & (Join-Path $repo 'core/host/tests/interop/run-sunshine.ps1') -Sunshine $Sunshine }
        Invoke-Step 'interop: Sunshine encrypted' {
            & (Join-Path $repo 'core/host/tests/interop/run-sunshine.ps1') -Sunshine $Sunshine -Encrypted
        }
    }
}

if ($Linux) {
    if ($LinuxImage -notmatch '^[a-zA-Z0-9][a-zA-Z0-9_.:/@-]*$') { throw 'Unexpected image name.' }
    # The core every port shares; the client itself has a toolbox of its own. The checkout is
    # mounted read-only and copied inside; builds stay in the rustylight-cross-linux
    # volume.
    $packages = '-p rustylight-host -p rustylight-stream -p rustylight-app'
    $prepare = @'
set -euo pipefail
rm -rf /work/src && mkdir -p /work/src
cd /src
tar --exclude=./target --exclude=./.git --exclude=./.impeccable --exclude=./clients/android/.gradle \
    --exclude=./clients/android/.kotlin --exclude=./clients/android/build --exclude=./clients/android/app/build \
    -cf - . | tar -xf - -C /work/src
cd /work/src
export CARGO_TARGET_DIR=/work/target
'@
    # A here-string ends without a line break; the commands go on the next line.
    $prepare += "`n"
    $linuxRun = {
        param([string]$Script, [string]$Image = $LinuxImage, [string]$Platform = 'linux/amd64', [string]$Pull = 'never')
        docker run --rm "--pull=$Pull" "--platform=$Platform" `
            --mount "type=bind,source=$repo,target=/src,readonly" `
            --mount 'type=volume,source=rustylight-cross-linux,target=/work' `
            --entrypoint /bin/bash $Image -c $Script.Replace("`r`n", "`n")
    }
    Invoke-Step 'Linux client: clippy, tests, decoder' { ./scripts/release/build-linux.ps1 -Test }
    Invoke-Step 'Linux x64: clippy and tests' {
        & $linuxRun ($prepare + "cargo clippy $packages --all-targets --locked -- -D warnings`ncargo test $packages --locked`n")
    }
    Invoke-Step 'Linux arm64: stream tests under QEMU' {
        # Built by the cross compiler, run in an arm64 Ubuntu: the NEON path of the FEC runs for real.
        # One test at a time, as the webOS stand does: emulated threads in parallel are slow enough
        # to break the tests that measure time.
        & $linuxRun ($prepare + @'
binary=$(cargo test -p rustylight-stream --locked --target aarch64-unknown-linux-gnu --no-run --message-format=json \
    | grep -o '"executable":"[^"]*"' | cut -d'"' -f4 | grep rustylight_stream | head -n1)
test -n "$binary"
mkdir -p /work/arm64 && cp "$binary" /work/arm64/stream-tests
'@)
        if ($LASTEXITCODE) { return }
        & $linuxRun -Image 'ubuntu:24.04' -Platform 'linux/arm64' -Pull missing -Script '/work/arm64/stream-tests --test-threads=1'
    }
}

if ($Mac) {
    if (-not (Test-Path -LiteralPath (Join-Path $MacKit 'MacOSX14.5.sdk'))) { throw "No macOS kit at $MacKit (MacOSX14.5.sdk, py/ziglang, bin/)." }
    if (-not $Rustyshine) { $Rustyshine = Join-Path (Split-Path -Parent $repo) 'rustyshine' }
    $release = (Join-Path $Rustyshine 'scripts/release').Replace('\', '/')
    foreach ($wrapper in 'zig-cc.cmd', 'zig-cxx.cmd', 'zig-ar.cmd', 'zig-ranlib.cmd', 'clang-lld.cmd') {
        if (-not (Test-Path -LiteralPath "$release/$wrapper")) { throw "No $wrapper in ${release}: pass -Rustyshine <checkout>." }
    }
    $vs = & "${env:ProgramFiles(x86)}/Microsoft Visual Studio/Installer/vswhere.exe" -latest -property installationPath 2>$null
    $clang = Join-Path $vs 'VC/Tools/Llvm/x64/bin/clang.exe'
    $cmake = Join-Path $vs 'Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin/cmake.exe'
    $ninja = Join-Path $vs 'Common7/IDE/CommonExtensions/Microsoft/CMake/Ninja/ninja.exe'
    foreach ($tool in $clang, $cmake, $ninja) { if (-not (Test-Path -LiteralPath $tool)) { throw "Visual Studio tool missing: $tool" } }
    $python = (Get-Command python -CommandType Application | Select-Object -First 1).Source
    # The same environment as scripts/release/build-macos-dmg.ps1, kept to this process.
    $saved = @{}
    $macEnvironment = @{
        Path = @((Split-Path $clang), (Split-Path $cmake), (Split-Path $ninja), $env:Path) -join [IO.Path]::PathSeparator
        SDKROOT = Join-Path $MacKit 'MacOSX14.5.sdk'
        MACOSX_DEPLOYMENT_TARGET = '13.0'
        RUSTYSHINE_RELEASE_ZIG = Join-Path $MacKit 'py/ziglang/zig.exe'
        RUSTYSHINE_RELEASE_CLANG = $clang
        RUSTYSHINE_RELEASE_PYTHON = $python
        CC_aarch64_apple_darwin = "$release/zig-cc.cmd"
        CXX_aarch64_apple_darwin = "$release/zig-cxx.cmd"
        AR_aarch64_apple_darwin = "$release/zig-ar.cmd"
        RANLIB_aarch64_apple_darwin = "$release/zig-ranlib.cmd"
        CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER = "$release/clang-lld.cmd"
        CMAKE_aarch64_apple_darwin = $cmake
        CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin = (Join-Path $repo 'scripts/release/macos-toolchain.cmake').Replace('\', '/')
        CMAKE_GENERATOR = 'Ninja'
        CMAKE_POLICY_VERSION_MINIMUM = '3.5'
        PYTHON = $python.Replace('\', '/')
        RUSTYLIGHT_RUSTYSHINE_RELEASE = $release
        RUSTYLIGHT_INSTALL_NAME_TOOL = Join-Path $MacKit 'bin/llvm-install-name-tool.exe'
    }
    foreach ($name in $macEnvironment.Keys) {
        $saved[$name] = [Environment]::GetEnvironmentVariable($name)
        [Environment]::SetEnvironmentVariable($name, $macEnvironment[$name])
    }
    try {
        # Nothing can run without a Mac: lint everything the Mac builds and compile its tests.
        Invoke-Step 'macOS arm64: cross clippy (player, launcher)' {
            cargo clippy --release --locked --target aarch64-apple-darwin -p rustylight -p rustylight-launcher --all-targets -- -D warnings
        }
        Invoke-Step 'macOS arm64: test build' {
            cargo test --release --locked --target aarch64-apple-darwin -p rustylight -p rustylight-launcher -p rustylight-stream --no-run
        }
    } finally {
        foreach ($name in $saved.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) }
    }
}

$results | Format-Table -AutoSize | Out-Host
Write-Host 'All checks passed.' -ForegroundColor Green
