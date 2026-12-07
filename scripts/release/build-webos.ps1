#Requires -Version 7.0
<#
.SYNOPSIS
Cross-build Rustylight for LG webOS TVs on Windows and pack the IPK.

.DESCRIPTION
Everything runs in the toolbox image of scripts/release/webos (webOS SDK, SDL2-webOS, Rust,
qemu, ares-cli), built on demand and tagged with a hash of that folder. The repository is
mounted read-only; the cargo cache and target folder live in Docker volumes, so a second
build is incremental. The IPK and its .sha256 land in -Out.

  ./scripts/release/build-webos.ps1                       # IPK in target/webos
  ./scripts/release/build-webos.ps1 -Test                 # armv7 tests under qemu
  ./scripts/release/build-webos.ps1 -Clean                # drop the image and the volumes
#>
[CmdletBinding()]
param(
    [string]$Out = (Join-Path $PSScriptRoot '../../target/webos'),
    [switch]$Test,
    [switch]$Clean
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$kit = Join-Path $PSScriptRoot 'webos'
$volumes = 'rustylight-webos-target', 'rustylight-webos-cargo'

$hash = (Get-ChildItem -LiteralPath $kit -Recurse -File | Sort-Object FullName | ForEach-Object {
        (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash + ' ' + $_.Name
    }) -join "`n"
$tag = 'rustylight-webos-kit:' + [Convert]::ToHexString(
    [Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($hash))).Substring(0, 12).ToLower()

if ($Clean) {
    docker image ls --format '{{.Repository}}:{{.Tag}}' 'rustylight-webos-kit' |
        ForEach-Object { docker image rm $_ | Out-Null }
    foreach ($volume in $volumes) { docker volume rm -f $volume | Out-Null }
    Write-Host 'Removed the webOS toolbox images and volumes.'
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
    if ($LASTEXITCODE) { throw "armv7 tests failed ($LASTEXITCODE)" }
    return
}
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$outPath = (Resolve-Path -LiteralPath $Out).Path
docker run --rm @mounts -v "${outPath}:/out" $tag sh /kit/build.sh /out
if ($LASTEXITCODE) { throw "The IPK did not build ($LASTEXITCODE)" }
Get-ChildItem -LiteralPath $outPath -Filter '*.ipk' | Sort-Object LastWriteTime | Select-Object -Last 1
