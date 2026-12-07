#Requires -Version 7.0
<#
.SYNOPSIS
Cross-build Rustylight for Apple Silicon on Windows and pack the release DMG.

.DESCRIPTION
The same cross toolchain as rustyshine/scripts/release/build-macos.ps1 (macOS SDK,
Zig as the C compiler, LLVM lld as the linker), whose zig-*.cmd and clang-lld.cmd
wrappers it borrows from a Rustyshine checkout next to this one. The binary is
checked for non-system libraries, then scripts/release/dmg/package.py signs the
bundle ad hoc and packs and verifies the DMG in Docker.

Example, with Visual Studio's LLVM and the macOS kit unpacked under %TEMP%:

  $vs = 'C:\Program Files\Microsoft Visual Studio\18\Professional'
  $mac = "$env:TEMP\rustyshine-mac-compile"
  ./scripts/release/build-macos-dmg.ps1 -Out target/release/Rustylight-macos-arm64.dmg `
      -Sdk "$mac\MacOSX14.5.sdk" -Zig "$mac\py\ziglang\zig.exe" `
      -Clang "$vs\VC\Tools\Llvm\x64\bin\clang.exe" `
      -CMake "$vs\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe" `
      -Ninja "$vs\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja\ninja.exe" `
      -InstallNameTool "$mac\bin\llvm-install-name-tool.exe" `
      -Rcodesign "$mac\sign\apple-codesign-0.29.0-x86_64-pc-windows-msvc\rcodesign.exe"
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Out,
    [Parameter(Mandatory)][string]$Sdk,
    [Parameter(Mandatory)][string]$Zig,
    [Parameter(Mandatory)][string]$Clang,
    [Parameter(Mandatory)][string]$CMake,
    [Parameter(Mandatory)][string]$Ninja,
    [Parameter(Mandatory)][string]$InstallNameTool,
    [Parameter(Mandatory)][string]$Rcodesign,
    [string]$RustyshineRelease = (Join-Path $PSScriptRoot '../../../rustyshine/scripts/release'),
    [string]$Python = 'python',
    [switch]$Offline
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Run this cross-build on Windows with PowerShell 7.' }
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$release = (Resolve-Path -LiteralPath $RustyshineRelease).Path.Replace('\', '/')
foreach ($wrapper in 'zig-cc.cmd', 'zig-cxx.cmd', 'zig-ar.cmd', 'zig-ranlib.cmd', 'clang-lld.cmd') {
    if (!(Test-Path -LiteralPath "$release/$wrapper")) { throw "Missing $wrapper in $release" }
}
$cargo = (Get-Command cargo -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$pythonPath = (Get-Command $Python -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$environment = [ordered]@{
    Path = ((Split-Path $Clang), (Split-Path $CMake), (Split-Path $Ninja), (Split-Path $cargo), $env:Path) -join [IO.Path]::PathSeparator
    SDKROOT = (Resolve-Path -LiteralPath $Sdk).Path
    MACOSX_DEPLOYMENT_TARGET = '13.0'
    RUSTYSHINE_RELEASE_ZIG = (Resolve-Path -LiteralPath $Zig).Path
    RUSTYSHINE_RELEASE_CLANG = (Resolve-Path -LiteralPath $Clang).Path
    RUSTYSHINE_RELEASE_PYTHON = $pythonPath
    CC_aarch64_apple_darwin = "$release/zig-cc.cmd"
    CXX_aarch64_apple_darwin = "$release/zig-cxx.cmd"
    AR_aarch64_apple_darwin = "$release/zig-ar.cmd"
    RANLIB_aarch64_apple_darwin = "$release/zig-ranlib.cmd"
    CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER = "$release/clang-lld.cmd"
    CMAKE_aarch64_apple_darwin = (Resolve-Path -LiteralPath $CMake).Path
    CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin = (Join-Path $PSScriptRoot 'macos-toolchain.cmake').Replace('\', '/')
    CMAKE_GENERATOR = 'Ninja'
    CMAKE_POLICY_VERSION_MINIMUM = '3.5'
    PYTHON = $pythonPath.Replace('\', '/')
    RUSTYLIGHT_RUSTYSHINE_RELEASE = $release
    RUSTYLIGHT_INSTALL_NAME_TOOL = (Resolve-Path -LiteralPath $InstallNameTool).Path
}
if ($Offline) { $environment.CARGO_NET_OFFLINE = 'true' }

$previous = @{}
Push-Location -LiteralPath $root
try {
    foreach ($name in $environment.Keys) {
        $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
        [Environment]::SetEnvironmentVariable($name, $environment[$name], 'Process')
    }
    & $cargo build --release --locked -p rustylight --bin rustylight --target aarch64-apple-darwin
    if ($LASTEXITCODE) { throw "cargo exited with code $LASTEXITCODE" }
    $binary = Join-Path $root 'target/aarch64-apple-darwin/release/rustylight'
    & $pythonPath scripts/check-macos-libraries.py $binary
    if ($LASTEXITCODE) { throw 'The macOS binary links a non-system library' }
    & $pythonPath -I scripts/release/dmg/package.py $binary $Out --rcodesign $Rcodesign
    if ($LASTEXITCODE) { throw "package.py exited with code $LASTEXITCODE" }
} finally {
    foreach ($name in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process')
    }
    Pop-Location
}
