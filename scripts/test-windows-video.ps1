[CmdletBinding()]
param(
    [ValidateSet('h264', 'hevc', 'av1')][string]$Codec = 'h264',
    [switch]$Visible
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$source = Join-Path $root 'clients/desktop/native/tests'
$build = Join-Path $root 'target/native-video-check'
$cmake = (Get-Command cmake -ErrorAction SilentlyContinue).Source
if (!$cmake) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $installation = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 Microsoft.VisualStudio.Component.VC.CMake.Project -property installationPath
    if ($installation) { $cmake = Join-Path $installation 'Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin/cmake.exe' }
    if (!$cmake) { throw 'Install CMake and the Visual Studio x64 C++ build tools.' }
}
# This stand-alone check uses a Visual Studio multi-configuration build even
# when the Rust workspace's environment selects Ninja for bundled libraries.
& $cmake -E env --unset=CMAKE_GENERATOR -- $cmake -S $source -B $build -A x64
if ($LASTEXITCODE) { throw 'CMake configuration failed.' }
& $cmake --build $build --config Release
if ($LASTEXITCODE) { throw 'Building the native decoder check failed.' }
$ctest = Join-Path (Split-Path -Parent $cmake) 'ctest.exe'
& $ctest --test-dir $build -C Release --output-on-failure
if ($LASTEXITCODE) { throw 'Native parser checks failed.' }
$fixture = Join-Path $build "$Codec.rlav"
& python -B (Join-Path $source 'generate_video.py') $fixture $Codec
if ($LASTEXITCODE) { throw 'Video generation failed. The check requires Python with PyAV and NumPy.' }
$extra = @()
if ($Visible) { $extra += '--visible' }
& (Join-Path $build 'Release/video-check.exe') $fixture @extra
if ($LASTEXITCODE) { throw "The $Codec decoder check failed." }
