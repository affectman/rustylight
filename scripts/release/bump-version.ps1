#!/usr/bin/env pwsh
# Sets the version of every Rustylight package:
#
#   pwsh -File scripts/release/bump-version.ps1 1.9.0 [-HostTag v1.9.0]
#
# The version lives in [workspace.package] of Cargo.toml: the crates inherit it, Gradle reads
# it for the Android versionName and versionCode, and scripts/package-macos.sh writes it into
# the bundle. Two files keep a copy because a package is built from them as they are: the
# macOS Info.plist (the DMG built on Windows) and the webOS appinfo.json. A test of core/app
# (`the_packages_carry_the_workspace_version`) fails while they differ.
#
# -HostTag also moves the interop run of .github/workflows/core.yml to that Rustyshine release.
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version,
    [ValidatePattern('^v\d+\.\d+\.\d+$')]
    [string]$HostTag
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path

function Set-Text([string]$Path, [string]$Pattern, [string]$Replacement) {
    $file = Join-Path $repo $Path
    $text = [System.IO.File]::ReadAllText($file)
    $regex = [regex]::new($Pattern, 'Multiline')
    if ($regex.Matches($text).Count -ne 1) { throw "$Path`: expected one match of $Pattern" }
    $next = $regex.Replace($text, $Replacement)
    if ($next -ne $text) {
        [System.IO.File]::WriteAllText($file, $next, [System.Text.UTF8Encoding]::new($false))
        Write-Host "$Path -> $Version"
    }
}

Set-Text 'Cargo.toml' '(?s)(\[workspace\.package\].*?^version = ")[^"]+(")' "`${1}$Version`${2}"
Set-Text 'clients/desktop/packaging/macos/Info.plist' '(<key>CFBundleShortVersionString</key><string>)[^<]+(</string>)' "`${1}$Version`${2}"
Set-Text 'clients/webos/packaging/appinfo.json' '^(\s*"version": ")[^"]+(",)' "`${1}$Version`${2}"
if ($HostTag) {
    Set-Text '.github/workflows/core.yml' '^(\s*ref: )v\d+\.\d+\.\d+$' "`${1}$HostTag"
}

# The workspace's own entries in Cargo.lock carry the version too.
Push-Location $repo
try {
    cargo update --workspace --offline
    if ($LASTEXITCODE) { throw "cargo update failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}
