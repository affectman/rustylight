# Configure the local Windows toolchain for Cargo and CMake-based dependencies.
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
if (Test-Path $vswhere) {
    # The developer shell calls vswhere by name; without it on PATH it prints an error.
    $env:Path = "$(Split-Path $vswhere);$env:Path"
    $install =& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($install) {
        $devShell = Join-Path $install 'Common7/Tools/Launch-VsDevShell.ps1'
        & $devShell -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
        $tools = Join-Path $install 'Common7/IDE/CommonExtensions/Microsoft/CMake'
        $env:Path = "$tools/CMake/bin;$tools/Ninja;$env:Path"
        $env:CMAKE_GENERATOR = 'Ninja'
    }
}
$env:CMAKE_POLICY_VERSION_MINIMUM = "3.5"
