#Requires -Version 7.0
<#
.SYNOPSIS
Build the AppImage of Rustylight for Linux x64 on Windows, or on Linux with Docker.

.DESCRIPTION
Everything runs in the toolbox image of scripts/release/linux (Ubuntu 22.04, FFmpeg, Rust),
built on demand and tagged with a hash of that folder. The repository is mounted read-only; the
cargo cache and target folder live in Docker volumes, so a second build is incremental. The
AppImage and its .sha256 land in -Out.

  ./scripts/release/build-linux.ps1                       # AppImage in target/linux
  ./scripts/release/build-linux.ps1 -Test                 # lint, tests and the decoder check
  ./scripts/release/build-linux.ps1 -Clean                # drop the image and the volumes
#>
[CmdletBinding()]
param(
    [string]$Out = (Join-Path $PSScriptRoot '../../target/linux'),
    [switch]$Test,
    [switch]$Clean
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$kit = Join-Path $PSScriptRoot 'linux'
$volumes = 'rustylight-linux-target', 'rustylight-linux-cargo'

$hash = (Get-ChildItem -LiteralPath $kit -Recurse -File | Sort-Object FullName | ForEach-Object {
        (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash + ' ' + $_.Name
    }) -join "`n"
$tag = 'rustylight-linux-kit:' + [Convert]::ToHexString(
    [Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($hash))).Substring(0, 12).ToLower()

if ($Clean) {
    docker image ls --format '{{.Repository}}:{{.Tag}}' 'rustylight-linux-kit' |
        ForEach-Object { docker image rm $_ | Out-Null }
    foreach ($volume in $volumes) { docker volume rm -f $volume | Out-Null }
    Write-Host 'Removed the Linux toolbox images and volumes.'
    return
}

docker image inspect $tag *> $null
if ($LASTEXITCODE) {
    Write-Host "Building the toolbox $tag"
    docker build -t $tag $kit
    if ($LASTEXITCODE) { throw 'The toolbox image did not build' }
}

$mounts = @(
    '-v', "${root}:/src:ro",
    '-v', "$($volumes[0]):/target",
    '-v', "$($volumes[1]):/usr/local/cargo/registry"
)
if ($Test) {
    docker run --rm @mounts $tag sh /kit/build.sh --test
    if ($LASTEXITCODE) { throw "The checks of the Linux client failed ($LASTEXITCODE)" }
    return
}
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$outPath = (Resolve-Path -LiteralPath $Out).Path
docker run --rm @mounts -v "${outPath}:/out" $tag sh /kit/build.sh /out
if ($LASTEXITCODE) { throw "The AppImage did not build ($LASTEXITCODE)" }
Get-Item -LiteralPath (Join-Path $outPath 'Rustylight-linux-x64.AppImage')
